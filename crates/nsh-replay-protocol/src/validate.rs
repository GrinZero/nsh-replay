use std::collections::{BTreeMap, HashMap, HashSet};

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

struct SurfaceTopology {
    epoch: u32,
    root: u32,
    parents: HashMap<u32, Option<u32>>,
    children: HashMap<u32, HashSet<u32>>,
    depths: HashMap<u32, usize>,
}

impl SurfaceTopology {
    fn new(epoch: u32, root: u32) -> Self {
        let mut parents = HashMap::new();
        parents.insert(root, None);
        let mut depths = HashMap::new();
        depths.insert(root, 1);
        Self {
            epoch,
            root,
            parents,
            children: HashMap::new(),
            depths,
        }
    }

    fn len(&self) -> usize {
        self.parents.len()
    }

    fn contains_node(&self, id: u32) -> bool {
        self.parents.contains_key(&id)
    }

    fn reset_for_epoch(&mut self, epoch: u32) {
        self.epoch = epoch;
        self.parents.clear();
        self.children.clear();
        self.depths.clear();
        self.parents.insert(self.root, None);
        self.depths.insert(self.root, 1);
    }

    fn unlink_child(&mut self, parent: u32, child: u32) {
        let remove_entry = if let Some(kids) = self.children.get_mut(&parent) {
            kids.remove(&child);
            kids.is_empty()
        } else {
            false
        };
        if remove_entry {
            self.children.remove(&parent);
        }
    }

    /// Inserts a node in O(1) when it has no known children, or attaches/reparents it in
    /// O(D + subtree) when it already exists or is referenced as a dangling parent.
    /// Returns `(max_affected_depth, node_count_delta)` where `node_count_delta` is `1` if
    /// `node_id` was newly inserted and `0` if it already existed.
    fn attach_or_reparent(
        &mut self,
        surface_id: u32,
        node_id: u32,
        new_parent: Option<u32>,
        max_depth: usize,
        seq: u64,
    ) -> Result<(usize, isize), ValidationError> {
        let old_parent_entry = self.parents.get(&node_id).copied();
        let has_preexisting_children = self.children.contains_key(&node_id);

        if old_parent_entry.is_none() && !has_preexisting_children {
            // Fast path: genuinely new leaf node insertion in O(1).
            let depth = match new_parent {
                None => 1,
                Some(pid) => self.depths.get(&pid).copied().unwrap_or(1) + 1,
            };
            if depth > max_depth {
                return Err(ValidationError::TreeDepthExceeded {
                    depth,
                    limit: max_depth,
                    seq,
                });
            }
            self.parents.insert(node_id, new_parent);
            self.depths.insert(node_id, depth);
            if let Some(pid) = new_parent {
                self.children.entry(pid).or_default().insert(node_id);
            }
            return Ok((depth, 1));
        }

        if let Some(old_parent) = old_parent_entry
            && old_parent == new_parent
        {
            let depth = self.depths.get(&node_id).copied().unwrap_or(1);
            return Ok((depth, 0));
        }

        // Reparenting an existing node — or materializing a previously dangling parent —
        // can create a cycle through nodes that already reference `node_id` as their parent.
        // Walk ancestors of new_parent in O(D) before mutating the topology.
        if let Some(pid) = new_parent {
            let mut cursor = Some(pid);
            let mut steps = 0usize;
            while let Some(curr) = cursor {
                if curr == node_id {
                    return Err(ValidationError::CycleDetected {
                        surface_id,
                        id: node_id,
                        seq,
                    });
                }
                steps += 1;
                if steps > max_depth {
                    break;
                }
                cursor = self.parents.get(&curr).copied().flatten();
            }
        }

        let new_depth = match new_parent {
            None => 1,
            Some(pid) => self.depths.get(&pid).copied().unwrap_or(1) + 1,
        };
        if new_depth > max_depth {
            return Err(ValidationError::TreeDepthExceeded {
                depth: new_depth,
                limit: max_depth,
                seq,
            });
        }

        if let Some(Some(old_pid)) = old_parent_entry {
            self.unlink_child(old_pid, node_id);
        }
        if let Some(new_pid) = new_parent {
            self.children.entry(new_pid).or_default().insert(node_id);
        }
        self.parents.insert(node_id, new_parent);
        self.depths.insert(node_id, new_depth);

        let mut deepest = new_depth;
        if self.children.contains_key(&node_id) {
            let mut stack = vec![(node_id, new_depth)];
            while let Some((curr, curr_depth)) = stack.pop() {
                if let Some(kids) = self.children.get(&curr) {
                    let child_depth = curr_depth + 1;
                    for &kid in kids {
                        if child_depth > max_depth {
                            return Err(ValidationError::TreeDepthExceeded {
                                depth: child_depth,
                                limit: max_depth,
                                seq,
                            });
                        }
                        self.depths.insert(kid, child_depth);
                        if child_depth > deepest {
                            deepest = child_depth;
                        }
                        if self.children.contains_key(&kid) {
                            stack.push((kid, child_depth));
                        }
                    }
                }
            }
        }

        let delta = if old_parent_entry.is_some() { 0 } else { 1 };
        Ok((deepest, delta))
    }

    /// Removes `node_id` and promotes its direct children to root (`parent = None`)
    /// in O(deg + subtree), updating cached depths for the orphaned subtrees.
    /// Returns `true` if `node_id` existed in `parents`.
    fn remove_node(&mut self, node_id: u32) -> bool {
        let removed = self.parents.remove(&node_id);
        if let Some(old_parent) = removed {
            self.depths.remove(&node_id);
            if let Some(pid) = old_parent {
                self.unlink_child(pid, node_id);
            }
        }

        if let Some(orphans) = self.children.remove(&node_id) {
            let mut stack: Vec<(u32, usize)> = Vec::new();
            for child in orphans {
                if let Some(p) = self.parents.get_mut(&child) {
                    *p = None;
                    self.depths.insert(child, 1);
                    if self.children.contains_key(&child) {
                        stack.push((child, 1));
                    }
                }
            }
            while let Some((curr, curr_depth)) = stack.pop() {
                if let Some(kids) = self.children.get(&curr) {
                    let child_depth = curr_depth + 1;
                    for &kid in kids {
                        self.depths.insert(kid, child_depth);
                        if self.children.contains_key(&kid) {
                            stack.push((kid, child_depth));
                        }
                    }
                }
            }
        }

        removed.is_some()
    }

    /// Unchecked parent update for `TraceBatch` ops (validated once at batch end via
    /// `rebuild_and_validate_depths`). Returns `1` if `child` was newly inserted, `0` otherwise.
    fn set_parent_unchecked(&mut self, child: u32, new_parent: Option<u32>) -> isize {
        match self.parents.get(&child).copied() {
            Some(old_parent) => {
                if old_parent != new_parent {
                    if let Some(old_pid) = old_parent {
                        self.unlink_child(old_pid, child);
                    }
                    if let Some(new_pid) = new_parent {
                        self.children.entry(new_pid).or_default().insert(child);
                    }
                    self.parents.insert(child, new_parent);
                }
                0
            }
            None => {
                self.parents.insert(child, new_parent);
                if let Some(new_pid) = new_parent {
                    self.children.entry(new_pid).or_default().insert(child);
                }
                1
            }
        }
    }

    /// Unchecked detachment for `OpV3::Remove` inside a `TraceBatch`.
    fn detach_unchecked(&mut self, id: u32) {
        if let Some(old_parent) = self.parents.get(&id).copied().flatten() {
            self.unlink_child(old_parent, id);
            self.parents.insert(id, None);
        }
    }

    /// Unchecked deletion for `OpV3::Delete` inside a `TraceBatch` in O(deg).
    /// Returns `true` if `id` existed in `parents`.
    fn delete_unchecked(&mut self, id: u32) -> bool {
        let removed = self.parents.remove(&id);
        if let Some(old_parent) = removed {
            self.depths.remove(&id);
            if let Some(pid) = old_parent {
                self.unlink_child(pid, id);
            }
        }
        if let Some(orphans) = self.children.remove(&id) {
            for child in orphans {
                if let Some(p) = self.parents.get_mut(&child) {
                    *p = None;
                }
            }
        }
        removed.is_some()
    }

    /// Replaces topology from a `Keyframe` snapshot in O(M).
    fn load_from_nodes<I>(&mut self, nodes: I)
    where
        I: IntoIterator<Item = (u32, Option<u32>)>,
    {
        self.parents.clear();
        self.children.clear();
        self.depths.clear();
        for (id, parent) in nodes {
            self.parents.insert(id, parent);
            if let Some(pid) = parent {
                self.children.entry(pid).or_default().insert(id);
            }
        }
    }

    /// O(M) iterative 3-color memoized DFS with zero per-node set allocations.
    /// Uses `self.depths` directly as the color/memo table:
    /// - absent: unvisited (white)
    /// - `0`: on current path (gray)
    /// - `>= 1`: finalized depth (black)
    fn rebuild_and_validate_depths(
        &mut self,
        surface_id: u32,
        max_depth: usize,
        seq: u64,
    ) -> Result<usize, ValidationError> {
        self.depths.clear();
        self.depths.reserve(self.parents.len());
        let mut path: Vec<u32> = Vec::new();
        let mut deepest = 0usize;

        for &start_id in self.parents.keys() {
            if self.depths.contains_key(&start_id) {
                continue;
            }
            path.clear();
            let mut cursor = Some(start_id);
            let mut base_depth = 0usize;

            while let Some(curr) = cursor {
                if let Some(&state) = self.depths.get(&curr) {
                    if state == 0 {
                        return Err(ValidationError::CycleDetected {
                            surface_id,
                            id: curr,
                            seq,
                        });
                    }
                    base_depth = state;
                    break;
                }
                if let Some(&parent_opt) = self.parents.get(&curr) {
                    self.depths.insert(curr, 0);
                    path.push(curr);
                    cursor = parent_opt;
                } else {
                    // Dangling parent reference terminates after counting 1 hop, matching
                    // the original parent-pointer walk semantics.
                    base_depth = 1;
                    break;
                }
            }

            for &node in path.iter().rev() {
                base_depth += 1;
                if base_depth > max_depth {
                    return Err(ValidationError::TreeDepthExceeded {
                        depth: base_depth,
                        limit: max_depth,
                        seq,
                    });
                }
                self.depths.insert(node, base_depth);
                if base_depth > deepest {
                    deepest = base_depth;
                }
            }
        }

        Ok(deepest)
    }
}

fn validate_surface_mirror_state(
    state: &SurfaceMirrorState,
    topology: &mut SurfaceTopology,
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
    for node in state.nodes.values() {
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
    }
    topology.load_from_nodes(state.nodes.iter().map(|(&id, n)| (id, n.parent)));
    topology.rebuild_and_validate_depths(state.surface_id, limits.max_tree_depth, seq)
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

    // Per-surface partitioned topology state with cached depths and children map.
    let mut surface_states: BTreeMap<u32, SurfaceTopology> = BTreeMap::new();
    let mut total_nodes: usize = 0;
    for (&sid, desc) in &trace.surfaces {
        check_viewport(&desc.viewport, limits.max_coord_abs, 0)?;
        surface_states.insert(sid, SurfaceTopology::new(0, desc.root));
        total_nodes += 1;
    }
    if total_nodes > limits.max_nodes {
        return Err(ValidationError::NodeCountExceeded {
            actual: total_nodes,
            limit: limits.max_nodes,
            seq: 0,
        });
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

        let is_new_surface = !surface_states.contains_key(&sid);
        if is_new_surface {
            let next_total = total_nodes + 1;
            if next_total > limits.max_nodes {
                return Err(ValidationError::NodeCountExceeded {
                    actual: next_total,
                    limit: limits.max_nodes,
                    seq,
                });
            }
        }
        let entry = surface_states.entry(sid).or_insert_with(|| {
            total_nodes += 1;
            SurfaceTopology::new(0, 0)
        });
        max_nodes_seen = max_nodes_seen.max(total_nodes);

        if ev.base.epoch > entry.epoch {
            total_nodes -= entry.len();
            entry.reset_for_epoch(ev.base.epoch);
            total_nodes += entry.len();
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
                    if !entry.contains_node(*pid) {
                        return Err(ValidationError::InvalidParentReference {
                            surface_id: sid,
                            parent: *pid,
                            child: *node_id,
                            seq,
                        });
                    }
                }
                let is_new = !entry.contains_node(*node_id);
                let next_total = total_nodes + usize::from(is_new);
                if next_total > limits.max_nodes {
                    return Err(ValidationError::NodeCountExceeded {
                        actual: next_total,
                        limit: limits.max_nodes,
                        seq,
                    });
                }
                let (depth, delta) = entry.attach_or_reparent(
                    sid,
                    *node_id,
                    *parent,
                    limits.max_tree_depth,
                    seq,
                )?;
                total_nodes = (total_nodes as isize + delta) as usize;
                max_nodes_seen = max_nodes_seen.max(total_nodes);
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
                        if !entry.contains_node(*pid) {
                            return Err(ValidationError::InvalidParentReference {
                                surface_id: sid,
                                parent: *pid,
                                child: *node_id,
                                seq,
                            });
                        }
                    }
                    let is_new = !entry.contains_node(*node_id);
                    let next_total = total_nodes + usize::from(is_new);
                    if next_total > limits.max_nodes {
                        return Err(ValidationError::NodeCountExceeded {
                            actual: next_total,
                            limit: limits.max_nodes,
                            seq,
                        });
                    }
                    let (depth, delta) = entry.attach_or_reparent(
                        sid,
                        *node_id,
                        *new_p_opt,
                        limits.max_tree_depth,
                        seq,
                    )?;
                    total_nodes = (total_nodes as isize + delta) as usize;
                    max_nodes_seen = max_nodes_seen.max(total_nodes);
                    max_depth_seen = max_depth_seen.max(depth);
                }
            }
            EventPayloadV3::UnregisterNode { node_id, .. } => {
                if entry.remove_node(*node_id) {
                    total_nodes -= 1;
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
                            if entry.contains_node(*id) && *id != entry.root {
                                return Err(ValidationError::DuplicateActiveNode {
                                    surface_id: sid,
                                    id: *id,
                                    seq,
                                });
                            }
                            let delta = entry.set_parent_unchecked(*id, None);
                            total_nodes = (total_nodes as isize + delta) as usize;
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
                            let delta = entry.set_parent_unchecked(*child, Some(*parent));
                            total_nodes = (total_nodes as isize + delta) as usize;
                            if total_nodes > limits.max_nodes {
                                return Err(ValidationError::NodeCountExceeded {
                                    actual: total_nodes,
                                    limit: limits.max_nodes,
                                    seq,
                                });
                            }
                            max_nodes_seen = max_nodes_seen.max(total_nodes);
                        }
                        OpV3::Remove { id } => {
                            topology_changed = true;
                            entry.detach_unchecked(*id);
                        }
                        OpV3::Delete { id } => {
                            topology_changed = true;
                            if entry.delete_unchecked(*id) {
                                total_nodes -= 1;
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
                    let depth =
                        entry.rebuild_and_validate_depths(sid, limits.max_tree_depth, seq)?;
                    max_depth_seen = max_depth_seen.max(depth);
                }
            }
            EventPayloadV3::Keyframe { state, .. } => {
                let prev_len = entry.len();
                let d = validate_surface_mirror_state(state, entry, limits, seq)?;
                let next_total = total_nodes - prev_len + entry.len();
                if next_total > limits.max_nodes {
                    return Err(ValidationError::NodeCountExceeded {
                        actual: next_total,
                        limit: limits.max_nodes,
                        seq,
                    });
                }
                total_nodes = next_total;
                max_depth_seen = max_depth_seen.max(d);
                max_nodes_seen = max_nodes_seen.max(total_nodes);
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
