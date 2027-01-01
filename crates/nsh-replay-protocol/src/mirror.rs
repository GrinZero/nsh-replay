use std::collections::BTreeMap;

use crate::schema::{
    EventPayloadV3, EventV3, InputMirrorState, MirrorNodeV3, NativeSnapshotState, NodeStyle, OpV3,
    PointerEventsMode, SurfaceAction, SurfaceDescriptor, SurfaceKind, SurfaceMirrorState,
    TouchDiagnosticState, TouchPhase, ViewportState,
};

/// Multi-surface mirror reducer partitioned strictly by `(surface_id, epoch)`.
///
/// Nodes from different surfaces NEVER share a namespace, parent pointer, or tree order.
#[derive(Debug, Clone, Default)]
pub struct MultiSurfaceMirrorReducer {
    surfaces: BTreeMap<u32, SurfaceMirrorState>,
}

impl MultiSurfaceMirrorReducer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_descriptors(descriptors: &BTreeMap<u32, SurfaceDescriptor>, epoch: u32) -> Self {
        let mut surfaces = BTreeMap::new();
        for (&sid, desc) in descriptors {
            surfaces.insert(sid, SurfaceMirrorState::new(desc, epoch));
        }
        Self { surfaces }
    }

    pub fn surface(&self, surface_id: u32) -> Option<&SurfaceMirrorState> {
        self.surfaces.get(&surface_id)
    }

    pub fn surfaces(&self) -> &BTreeMap<u32, SurfaceMirrorState> {
        &self.surfaces
    }

    pub fn is_surface_corrupted(&self, surface_id: u32) -> bool {
        self.surfaces.get(&surface_id).is_some_and(|s| s.corrupted)
    }

    pub fn approx_heap_bytes(&self) -> usize {
        self.surfaces
            .values()
            .map(SurfaceMirrorState::approx_heap_bytes)
            .sum()
    }

    fn ensure_surface_mut(
        &mut self,
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
    ) -> &mut SurfaceMirrorState {
        self.surfaces.entry(surface_id).or_insert_with(|| {
            let desc = SurfaceDescriptor {
                surface_id,
                window_instance,
                space_id,
                root: 0,
                kind: SurfaceKind::MainWindow,
                label_code: format!("surface_{surface_id}"),
                viewport: ViewportState::default(),
            };
            SurfaceMirrorState::new(&desc, epoch)
        })
    }

    pub fn apply_event(&mut self, event: &EventV3) {
        let sid = event.base.surface_id;
        let epoch = event.base.epoch;
        let seq = event.base.seq;

        if let EventPayloadV3::Keyframe { state, .. } = &event.payload {
            // Keyframe is strictly scoped to its own surface_id.
            let mut next = (**state).clone();
            next.surface_id = sid;
            next.epoch = epoch;
            self.surfaces.insert(sid, next);
            return;
        }

        if let EventPayloadV3::Gap { .. } = &event.payload {
            let surf = self.ensure_surface_mut(
                sid,
                event.base.window_instance,
                event.base.space_id,
                epoch,
            );
            surf.corrupted = true;
            return;
        }

        let surf =
            self.ensure_surface_mut(sid, event.base.window_instance, event.base.space_id, epoch);

        if epoch > surf.epoch {
            let desc = SurfaceDescriptor {
                surface_id: sid,
                window_instance: event.base.window_instance,
                space_id: event.base.space_id,
                root: surf.root,
                kind: SurfaceKind::MainWindow,
                label_code: format!("surface_{sid}"),
                viewport: surf.viewport.clone(),
            };
            *surf = SurfaceMirrorState::new(&desc, epoch);
        }

        if surf.corrupted {
            // Never silently mutate a corrupted surface mirror until a new epoch or Keyframe.
            return;
        }

        match &event.payload {
            EventPayloadV3::SurfaceLifecycle {
                action, viewport, ..
            } => {
                surf.viewport = viewport.clone();
                if let Some(root) = surf.nodes.get_mut(&surf.root) {
                    root.frame = [0.0, 0.0, viewport.w, viewport.h];
                    root.last_change_seq = seq;
                }
                if *action == SurfaceAction::Close {
                    surf.nodes.retain(|&id, _| id == surf.root);
                    if let Some(root) = surf.nodes.get_mut(&surf.root) {
                        root.children.clear();
                    }
                    surf.tree_order = vec![surf.root];
                    surf.last_touch = None;
                }
            }
            EventPayloadV3::RegisterNode {
                node_id,
                generation,
                parent,
                view_kind,
                role_code,
                test_id_code,
                privacy,
                frame,
                style,
                text,
                scroll_content,
                modal,
                placeholder,
                pointer_events,
            } => {
                let node_gen = if *generation > 0 {
                    surf.next_gen = surf.next_gen.max(*generation + 1);
                    *generation
                } else {
                    let g = surf.next_gen;
                    surf.next_gen += 1;
                    g
                };

                // Detach from any previous parent on same surface if re-registering.
                if let Some(prev_parent) = surf.nodes.get(node_id).and_then(|n| n.parent)
                    && let Some(old_p) = surf.nodes.get_mut(&prev_parent)
                {
                    old_p.children.retain(|&c| c != *node_id);
                }

                let existing_children = surf
                    .nodes
                    .get(node_id)
                    .map(|n| n.children.clone())
                    .unwrap_or_default();

                surf.nodes.insert(
                    *node_id,
                    MirrorNodeV3 {
                        id: *node_id,
                        generation: node_gen,
                        kind: *view_kind,
                        privacy: *privacy,
                        role_code: role_code.clone(),
                        test_id_code: test_id_code.clone(),
                        parent: *parent,
                        children: existing_children,
                        frame: *frame,
                        style: style.clone(),
                        pointer_events: *pointer_events,
                        text: text.as_ref().map(|t| t.display.clone()),
                        text_masked: text.as_ref().is_some_and(|t| t.masked),
                        text_char_len: text.as_ref().and_then(|t| t.char_len),
                        text_style: text.as_ref().and_then(|t| t.style.as_deref().cloned()),
                        input_state: None,
                        scroll_content: *scroll_content,
                        scroll_offset: [0.0, 0.0],
                        modal_state: modal.clone(),
                        placeholder: placeholder.clone(),
                        created_seq: seq,
                        last_change_seq: seq,
                    },
                );

                if let Some(pid) = *parent
                    && let Some(pnode) = surf.nodes.get_mut(&pid)
                {
                    if !pnode.children.contains(node_id) {
                        pnode.children.push(*node_id);
                    }
                    pnode.last_change_seq = seq;
                }
                if !surf.tree_order.contains(node_id) {
                    surf.tree_order.push(*node_id);
                }
            }
            EventPayloadV3::UpdateNode {
                node_id,
                generation,
                parent,
                frame,
                style,
                text,
                scroll_content,
                modal,
                privacy,
                pointer_events,
            } => {
                if let Some(new_parent_opt) = parent {
                    let old_parent = surf.nodes.get(node_id).and_then(|n| n.parent);
                    if old_parent != *new_parent_opt {
                        if let Some(old_p) = old_parent
                            && let Some(pnode) = surf.nodes.get_mut(&old_p)
                        {
                            pnode.children.retain(|&c| c != *node_id);
                        }
                        if let Some(new_p) = *new_parent_opt
                            && let Some(pnode) = surf.nodes.get_mut(&new_p)
                            && !pnode.children.contains(node_id)
                        {
                            pnode.children.push(*node_id);
                        }
                        if let Some(node) = surf.nodes.get_mut(node_id) {
                            node.parent = *new_parent_opt;
                        }
                    }
                }

                if let Some(node) = surf.nodes.get_mut(node_id) {
                    if *generation > 0 {
                        node.generation = *generation;
                    }
                    if let Some(f) = frame {
                        node.frame = *f;
                    }
                    if let Some(s) = style {
                        node.style = s.clone();
                    }
                    if let Some(t) = text {
                        node.text = Some(t.display.clone());
                        node.text_masked = t.masked;
                        node.text_char_len = t.char_len;
                        node.text_style = t.style.as_deref().cloned();
                    }
                    if let Some(sc) = scroll_content {
                        node.scroll_content = Some(*sc);
                    }
                    if let Some(m) = modal {
                        node.modal_state = Some(m.clone());
                    }
                    if let Some(p) = privacy {
                        node.privacy = *p;
                    }
                    if let Some(pe) = pointer_events {
                        node.pointer_events = *pe;
                    }
                    node.last_change_seq = seq;
                }
            }
            EventPayloadV3::UnregisterNode { node_id, .. } => {
                if let Some(removed) = surf.nodes.remove(node_id) {
                    if let Some(p) = removed.parent
                        && let Some(pnode) = surf.nodes.get_mut(&p)
                    {
                        pnode.children.retain(|&c| c != *node_id);
                    }
                    for child_id in removed.children {
                        if let Some(cnode) = surf.nodes.get_mut(&child_id)
                            && cnode.parent == Some(*node_id)
                        {
                            cnode.parent = None;
                        }
                    }
                }
                surf.tree_order.retain(|&n| n != *node_id);
            }
            EventPayloadV3::ViewportInsets { viewport } => {
                surf.viewport = viewport.clone();
                if let Some(root) = surf.nodes.get_mut(&surf.root) {
                    root.frame = [0.0, 0.0, viewport.w, viewport.h];
                    root.last_change_seq = seq;
                }
            }
            EventPayloadV3::Scroll {
                node_id,
                offset,
                content_size,
                ..
            } => {
                if let Some(node) = surf.nodes.get_mut(node_id) {
                    node.scroll_offset = *offset;
                    if let Some(cs) = content_size {
                        node.scroll_content = Some(*cs);
                    }
                    node.last_change_seq = seq;
                }
            }
            EventPayloadV3::Touch {
                phase,
                x,
                y,
                target,
                target_resolution,
                masked,
                ..
            } => {
                if *phase == TouchPhase::Start {
                    surf.last_touch = Some(TouchDiagnosticState {
                        seq,
                        t_us: event.base.t_us,
                        x: *x,
                        y: *y,
                        target: *target,
                        target_resolution: *target_resolution,
                        masked: *masked,
                        activated_handler: None,
                        suppressed_reason: None,
                    });
                }
            }
            EventPayloadV3::Activation {
                handler_node,
                suppressed_reason,
                ..
            } => {
                if let Some(last) = &mut surf.last_touch {
                    last.activated_handler = Some(*handler_node);
                    if suppressed_reason.is_some() {
                        last.suppressed_reason = suppressed_reason.clone();
                    }
                }
            }
            EventPayloadV3::InputState {
                node_id,
                redacted,
                secure,
                ime_composing,
                char_len,
                state_bucket,
                ..
            } => {
                if let Some(node) = surf.nodes.get_mut(node_id) {
                    node.input_state = Some(InputMirrorState {
                        redacted: *redacted,
                        secure: *secure,
                        ime_composing: *ime_composing,
                        char_len: *char_len,
                        state_bucket: *state_bucket,
                    });
                    node.last_change_seq = seq;
                }
            }
            EventPayloadV3::NativeSnapshot {
                snapshot_id,
                captured_at_us,
                partial,
                partial_reason,
                viewport,
                nodes,
            } => {
                surf.viewport = viewport.clone();
                surf.native_snapshot = Some(NativeSnapshotState {
                    snapshot_id: *snapshot_id,
                    seq,
                    captured_at_us: *captured_at_us,
                    partial: *partial,
                    partial_reason: partial_reason.clone(),
                    nodes: nodes.clone(),
                });
            }
            EventPayloadV3::TraceBatch { ops, .. } => {
                for op in ops {
                    apply_op_to_surface(surf, op, seq);
                }
            }
            EventPayloadV3::Pointer { .. } | EventPayloadV3::Mark { .. } => {}
            EventPayloadV3::Keyframe { .. } | EventPayloadV3::Gap { .. } => unreachable!(),
        }
    }
}

fn apply_op_to_surface(surf: &mut SurfaceMirrorState, op: &OpV3, seq: u64) {
    match op {
        OpV3::Create {
            id,
            kind,
            privacy,
            generation,
            test_id_code,
        } => {
            let node_gen = if *generation > 0 {
                surf.next_gen = surf.next_gen.max(*generation + 1);
                *generation
            } else {
                let g = surf.next_gen;
                surf.next_gen += 1;
                g
            };
            surf.nodes.insert(
                *id,
                MirrorNodeV3 {
                    id: *id,
                    generation: node_gen,
                    kind: *kind,
                    privacy: *privacy,
                    role_code: None,
                    test_id_code: test_id_code.clone(),
                    parent: None,
                    children: Vec::new(),
                    frame: [0.0, 0.0, 0.0, 0.0],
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
                    created_seq: seq,
                    last_change_seq: seq,
                },
            );
        }
        OpV3::Insert {
            parent,
            child,
            before,
        } => {
            let prev_parent = surf.nodes.get(child).and_then(|n| n.parent);
            if let Some(old_p) = prev_parent
                && let Some(pnode) = surf.nodes.get_mut(&old_p)
            {
                pnode.children.retain(|&c| c != *child);
            }
            if let Some(pnode) = surf.nodes.get_mut(parent) {
                pnode.children.retain(|&c| c != *child);
                if let Some(before_id) = before {
                    if let Some(pos) = pnode.children.iter().position(|&c| c == *before_id) {
                        pnode.children.insert(pos, *child);
                    } else {
                        pnode.children.push(*child);
                    }
                } else {
                    pnode.children.push(*child);
                }
                pnode.last_change_seq = seq;
            }
            if let Some(cnode) = surf.nodes.get_mut(child) {
                cnode.parent = Some(*parent);
                cnode.last_change_seq = seq;
            }
        }
        OpV3::Remove { id } => {
            let prev_parent = surf.nodes.get(id).and_then(|n| n.parent);
            if let Some(p) = prev_parent
                && let Some(pnode) = surf.nodes.get_mut(&p)
            {
                pnode.children.retain(|&c| c != *id);
                pnode.last_change_seq = seq;
            }
            if let Some(node) = surf.nodes.get_mut(id) {
                node.parent = None;
                node.last_change_seq = seq;
            }
        }
        OpV3::Delete { id } => {
            if let Some(removed) = surf.nodes.remove(id) {
                if let Some(p) = removed.parent
                    && let Some(pnode) = surf.nodes.get_mut(&p)
                {
                    pnode.children.retain(|&c| c != *id);
                }
                for child_id in removed.children {
                    if let Some(cnode) = surf.nodes.get_mut(&child_id)
                        && cnode.parent == Some(*id)
                    {
                        cnode.parent = None;
                    }
                }
            }
            surf.tree_order.retain(|&n| n != *id);
        }
        OpV3::Frame { id, x, y, w, h } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.frame = [*x, *y, *w, *h];
                node.last_change_seq = seq;
            }
        }
        OpV3::Style {
            id,
            bg,
            radius,
            opacity,
            overflow_hidden,
            hidden,
            border_color,
            border_width,
        } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.style = NodeStyle {
                    bg: bg.clone(),
                    radius: *radius,
                    opacity: *opacity,
                    overflow_hidden: *overflow_hidden,
                    hidden: *hidden,
                    border_color: border_color.clone(),
                    border_width: *border_width,
                };
                node.last_change_seq = seq;
            }
        }
        OpV3::Text {
            id,
            display,
            masked,
            char_len,
            style,
        } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.text = Some(display.clone());
                node.text_masked = *masked;
                node.text_char_len = *char_len;
                node.text_style = style.as_deref().cloned();
                node.last_change_seq = seq;
            }
        }
        OpV3::Input {
            id,
            redacted,
            secure,
            ime_composing,
            char_len,
        } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.input_state = Some(InputMirrorState {
                    redacted: *redacted,
                    secure: *secure,
                    ime_composing: *ime_composing,
                    char_len: *char_len,
                    state_bucket: None,
                });
                node.last_change_seq = seq;
            }
        }
        OpV3::ScrollContent { id, w, h } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.scroll_content = Some([*w, *h]);
                node.last_change_seq = seq;
            }
        }
        OpV3::Modal {
            id,
            presented,
            animation,
            presentation,
        } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.modal_state = Some(crate::schema::ModalMirrorState {
                    presented: *presented,
                    animation: animation.clone(),
                    presentation: presentation.clone(),
                });
                node.last_change_seq = seq;
            }
        }
        OpV3::Placeholder {
            id,
            control,
            reason,
        } => {
            if let Some(node) = surf.nodes.get_mut(id) {
                node.placeholder = Some(crate::schema::PlaceholderInfo {
                    control: control.clone(),
                    reason: reason.clone(),
                });
                node.last_change_seq = seq;
            }
        }
        OpV3::TreeOrder { order } => {
            surf.tree_order = order.clone();
        }
    }
}
