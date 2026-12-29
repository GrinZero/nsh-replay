use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::schema::{
    EventPayload, Fnv1a64Writer, MirrorState, Op, PROTOCOL_MAJOR, TraceFileV2, format_checksum,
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
    #[error("duplicate create for active node {id} at seq {seq}")]
    DuplicateActiveNode { id: u32, seq: u64 },
    #[error("node count exceeded limit ({actual} > {limit}) at seq {seq}")]
    NodeCountExceeded {
        actual: usize,
        limit: usize,
        seq: u64,
    },
    #[error("cycle detected involving node {id} at seq {seq}")]
    CycleDetected { id: u32, seq: u64 },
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
    #[error("event count mismatch: header={expected}, actual={actual} (file truncated)")]
    EventCountMismatch { expected: usize, actual: usize },
    #[error("checksum mismatch: expected={expected}, actual={actual} (file truncated or tampered)")]
    ChecksumMismatch { expected: String, actual: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    pub event_count: usize,
    pub max_nodes_seen: usize,
    pub max_depth_seen: usize,
    pub gap_count: usize,
}

fn check_coord(v: f32, limit: f32, seq: u64) -> Result<(), ValidationError> {
    if !v.is_finite() || v.abs() > limit {
        return Err(ValidationError::OutOfBoundsCoord { value: v, seq });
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

fn validate_tree_structure(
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
                return Err(ValidationError::CycleDetected { id: curr, seq });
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

fn validate_mirror_state(
    state: &MirrorState,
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
    let mut parents = BTreeMap::new();
    for (&id, node) in &state.nodes {
        for &c in &node.frame {
            check_coord(c, limits.max_coord_abs, seq)?;
        }
        if let Some(bg) = &node.style.bg {
            check_color(bg, seq)?;
        }
        if let Some(bc) = &node.style.border_color {
            check_color(bc, seq)?;
        }
        parents.insert(id, node.parent);
    }
    validate_tree_structure(&parents, limits.max_tree_depth, seq)
}

pub fn validate_trace_bytes(
    bytes: &[u8],
    limits: ImportLimits,
) -> Result<(TraceFileV2, ValidationReport), ValidationError> {
    if bytes.len() > limits.max_file_bytes {
        return Err(ValidationError::FileTooLarge {
            actual: bytes.len(),
            limit: limits.max_file_bytes,
        });
    }
    let trace: TraceFileV2 = serde_json::from_slice(bytes)
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let report = validate_trace_file(&trace, limits)?;
    Ok((trace, report))
}

pub fn validate_trace_file(
    trace: &TraceFileV2,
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

    check_coord(trace.viewport.w, limits.max_coord_abs, 0)?;
    check_coord(trace.viewport.h, limits.max_coord_abs, 0)?;
    for &i in &trace.viewport.inset {
        check_coord(i, limits.max_coord_abs, 0)?;
    }

    let mut prev_seq = 0u64;
    let mut parents: BTreeMap<u32, Option<u32>> = BTreeMap::new();
    parents.insert(trace.root, None);
    let mut active_epoch = 0u32;
    let mut max_nodes_seen = 1usize;
    let mut max_depth_seen = 1usize;
    let mut gap_count = 0usize;

    for (idx, ev) in trace.events.iter().enumerate() {
        let seq = ev.base.seq;
        if idx > 0 && seq <= prev_seq {
            return Err(ValidationError::NonMonotonicSeq {
                index: idx,
                prev: prev_seq,
                curr: seq,
            });
        }
        prev_seq = seq;

        if ev.base.epoch > active_epoch {
            active_epoch = ev.base.epoch;
            parents.clear();
            parents.insert(trace.root, None);
        }

        match &ev.payload {
            EventPayload::Commit { ops, .. } => {
                let mut topology_changed = false;
                for op in ops {
                    match op {
                        Op::Create { id, .. } => {
                            topology_changed = true;
                            if parents.contains_key(id) {
                                return Err(ValidationError::DuplicateActiveNode { id: *id, seq });
                            }
                            parents.insert(*id, None);
                            if parents.len() > limits.max_nodes {
                                return Err(ValidationError::NodeCountExceeded {
                                    actual: parents.len(),
                                    limit: limits.max_nodes,
                                    seq,
                                });
                            }
                            max_nodes_seen = max_nodes_seen.max(parents.len());
                        }
                        Op::Insert { parent, child, .. } => {
                            topology_changed = true;
                            if parent == child {
                                return Err(ValidationError::CycleDetected { id: *child, seq });
                            }
                            parents.insert(*child, Some(*parent));
                        }
                        Op::Remove { id } => {
                            topology_changed = true;
                            if let Some(p) = parents.get_mut(id) {
                                *p = None;
                            }
                        }
                        Op::Delete { id } => {
                            topology_changed = true;
                            parents.remove(id);
                            for p in parents.values_mut() {
                                if *p == Some(*id) {
                                    *p = None;
                                }
                            }
                        }
                        Op::Frame { x, y, w, h, .. } => {
                            for &v in &[*x, *y, *w, *h] {
                                check_coord(v, limits.max_coord_abs, seq)?;
                            }
                        }
                        Op::FrameFrom { rates, .. } => {
                            for &v in rates {
                                check_coord(v, limits.max_coord_abs, seq)?;
                            }
                        }
                        Op::FrameContent { w, h, .. } => {
                            for &v in &[*w, *h] {
                                check_coord(v, limits.max_coord_abs, seq)?;
                            }
                        }
                        Op::Overflow { extent, .. } => {
                            if let Some(ext) = extent {
                                for &v in ext {
                                    check_coord(v, limits.max_coord_abs, seq)?;
                                }
                            }
                        }
                        Op::Style {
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
                        Op::ScrollContent { w, h, .. } => {
                            check_coord(*w, limits.max_coord_abs, seq)?;
                            check_coord(*h, limits.max_coord_abs, seq)?;
                        }
                        Op::Text { style, .. } => {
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
                        Op::TreeOrder { .. }
                        | Op::Input { .. }
                        | Op::Modal { .. }
                        | Op::Placeholder { .. } => {}
                    }
                }
                if topology_changed {
                    let depth = validate_tree_structure(&parents, limits.max_tree_depth, seq)?;
                    max_depth_seen = max_depth_seen.max(depth);
                }
            }
            EventPayload::Tap { x, y, .. } | EventPayload::Pointer { x, y, .. } => {
                check_coord(*x, limits.max_coord_abs, seq)?;
                check_coord(*y, limits.max_coord_abs, seq)?;
            }
            EventPayload::Scroll { x, y, .. } => {
                check_coord(*x, limits.max_coord_abs, seq)?;
                check_coord(*y, limits.max_coord_abs, seq)?;
            }
            EventPayload::Viewport { w, h, inset } => {
                check_coord(*w, limits.max_coord_abs, seq)?;
                check_coord(*h, limits.max_coord_abs, seq)?;
                for &v in inset {
                    check_coord(v, limits.max_coord_abs, seq)?;
                }
            }
            EventPayload::Checkpoint { state, .. } => {
                let d = validate_mirror_state(state, limits, seq)?;
                max_depth_seen = max_depth_seen.max(d);
                parents = state
                    .nodes
                    .iter()
                    .map(|(&id, n)| (id, n.parent))
                    .collect();
                max_nodes_seen = max_nodes_seen.max(parents.len());
            }
            EventPayload::Gap { .. } => {
                gap_count += 1;
            }
            EventPayload::Applied { .. } | EventPayload::Mark { .. } => {}
        }
    }

    Ok(ValidationReport {
        event_count: trace.events.len(),
        max_nodes_seen,
        max_depth_seen,
        gap_count,
    })
}
