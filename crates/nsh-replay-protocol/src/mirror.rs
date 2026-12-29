use std::collections::HashSet;

use crate::schema::{
    EventPayload, EventV2, FrameContentState, FrameFromState, InputMirrorState, MirrorNode,
    MirrorState, ModalMirrorState, NodeStyle, Op, PlaceholderInfo, ViewportState,
};

#[derive(Debug, Clone)]
pub struct MirrorReducer {
    state: MirrorState,
    applied_set: HashSet<u64>,
    unapplied_set: HashSet<u64>,
}

impl MirrorReducer {
    pub fn new(root: u32, epoch: u32, viewport: ViewportState) -> Self {
        Self {
            state: MirrorState::new(root, epoch, viewport),
            applied_set: HashSet::new(),
            unapplied_set: HashSet::new(),
        }
    }

    pub fn from_state(state: MirrorState) -> Self {
        let applied_set = state.applied_batches.iter().copied().collect();
        let unapplied_set = state.unapplied_batches.iter().copied().collect();
        Self {
            state,
            applied_set,
            unapplied_set,
        }
    }

    pub fn state(&self) -> &MirrorState {
        &self.state
    }

    pub fn is_corrupted(&self) -> bool {
        self.state.corrupted
    }

    pub fn apply_event(&mut self, event: &EventV2) {
        if let EventPayload::Checkpoint { state, .. } = &event.payload {
            self.state = (**state).clone();
            self.applied_set = self.state.applied_batches.iter().copied().collect();
            self.unapplied_set = self.state.unapplied_batches.iter().copied().collect();
            return;
        }

        if let EventPayload::Gap { .. } = &event.payload {
            // Once a structural gap occurs, stop mutating the mirror until a fresh trusted epoch/checkpoint.
            self.state.corrupted = true;
            return;
        }

        if event.base.epoch > self.state.epoch {
            // A fresh epoch resets the mirror to an empty root so a new mount starts clean.
            self.state = MirrorState::new(
                self.state.root,
                event.base.epoch,
                self.state.viewport.clone(),
            );
            self.applied_set.clear();
            self.unapplied_set.clear();
        }

        if self.state.corrupted {
            // Never silently recover or apply incremental deltas on top of a corrupted mirror.
            return;
        }

        let seq = event.base.seq;
        match &event.payload {
            EventPayload::Commit { batch, ops, .. } => {
                for op in ops {
                    self.apply_op(op, seq, *batch);
                }
                if !self.applied_set.contains(batch) && self.unapplied_set.insert(*batch) {
                    self.state.unapplied_batches.push(*batch);
                }
            }
            EventPayload::Applied { batches } => {
                for &b in batches {
                    if self.unapplied_set.remove(&b) {
                        self.state.unapplied_batches.retain(|&u| u != b);
                    }
                    if self.applied_set.insert(b) {
                        self.state.applied_batches.push(b);
                    }
                }
            }
            EventPayload::Scroll { id, x, y, .. } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.scroll_offset = [*x, *y];
                    node.last_change_seq = seq;
                }
            }
            EventPayload::Viewport { w, h, inset } => {
                self.state.viewport = ViewportState {
                    w: *w,
                    h: *h,
                    inset: *inset,
                };
                if let Some(root) = self.state.nodes.get_mut(&self.state.root) {
                    root.frame = [0.0, 0.0, *w, *h];
                    root.last_change_seq = seq;
                }
            }
            EventPayload::Tap { .. }
            | EventPayload::Pointer { .. }
            | EventPayload::Mark { .. } => {}
            EventPayload::Checkpoint { .. } | EventPayload::Gap { .. } => unreachable!(),
        }
    }

    pub fn apply_op(&mut self, op: &Op, seq: u64, batch: u64) {
        match op {
            Op::Create {
                id,
                kind,
                privacy,
                generation,
            } => {
                let node_gen = if *generation > 0 {
                    self.state.next_gen = self.state.next_gen.max(*generation + 1);
                    *generation
                } else {
                    let g = self.state.next_gen;
                    self.state.next_gen += 1;
                    g
                };
                self.state.nodes.insert(
                    *id,
                    MirrorNode {
                        id: *id,
                        generation: node_gen,
                        kind: *kind,
                        privacy: *privacy,
                        parent: None,
                        children: Vec::new(),
                        frame: [0.0, 0.0, 0.0, 0.0],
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
                        created_seq: seq,
                        last_change_seq: seq,
                        last_change_batch: Some(batch),
                    },
                );
            }
            Op::Insert {
                parent,
                child,
                before,
            } => {
                // First detach child from previous parent if any.
                let prev_parent = self.state.nodes.get(child).and_then(|n| n.parent);
                if let Some(old_p) = prev_parent {
                    if let Some(old_parent_node) = self.state.nodes.get_mut(&old_p) {
                        old_parent_node.children.retain(|&c| c != *child);
                    }
                }
                if let Some(parent_node) = self.state.nodes.get_mut(parent) {
                    parent_node.children.retain(|&c| c != *child);
                    if let Some(before_id) = before {
                        if let Some(pos) = parent_node.children.iter().position(|&c| c == *before_id)
                        {
                            parent_node.children.insert(pos, *child);
                        } else {
                            parent_node.children.push(*child);
                        }
                    } else {
                        parent_node.children.push(*child);
                    }
                    parent_node.last_change_seq = seq;
                    parent_node.last_change_batch = Some(batch);
                }
                if let Some(child_node) = self.state.nodes.get_mut(child) {
                    child_node.parent = Some(*parent);
                    child_node.last_change_seq = seq;
                    child_node.last_change_batch = Some(batch);
                }
            }
            Op::Remove { id } => {
                let prev_parent = self.state.nodes.get(id).and_then(|n| n.parent);
                if let Some(p) = prev_parent {
                    if let Some(pnode) = self.state.nodes.get_mut(&p) {
                        pnode.children.retain(|&c| c != *id);
                        pnode.last_change_seq = seq;
                        pnode.last_change_batch = Some(batch);
                    }
                }
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.parent = None;
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Delete { id } => {
                if let Some(removed) = self.state.nodes.remove(id) {
                    if let Some(p) = removed.parent {
                        if let Some(pnode) = self.state.nodes.get_mut(&p) {
                            pnode.children.retain(|&c| c != *id);
                        }
                    }
                    // Detach children without deleting independent child nodes (matches spec).
                    for child_id in removed.children {
                        if let Some(cnode) = self.state.nodes.get_mut(&child_id) {
                            if cnode.parent == Some(*id) {
                                cnode.parent = None;
                            }
                        }
                    }
                }
                self.state.tree_order.retain(|&n| n != *id);
            }
            Op::Frame { id, x, y, w, h } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.frame = [*x, *y, *w, *h];
                    node.frame_from = None;
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::FrameFrom {
                id,
                from,
                rates,
                side,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.frame_from = Some(FrameFromState {
                        from: *from,
                        rates: *rates,
                        side: side.clone(),
                    });
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::FrameContent { id, resize, w, h } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.frame_content = Some(FrameContentState {
                        resize: resize.clone(),
                        w: *w,
                        h: *h,
                    });
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Overflow { id, extent } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.overflow_extent = *extent;
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::TreeOrder { order } => {
                self.state.tree_order = order.clone();
            }
            Op::Style {
                id,
                bg,
                radius,
                opacity,
                overflow_hidden,
                hidden,
                border_color,
                border_width,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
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
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Text {
                id,
                display,
                masked,
                char_len,
                style,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.text = Some(display.clone());
                    node.text_masked = *masked;
                    node.text_char_len = *char_len;
                    node.text_style = style.as_deref().cloned();
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Input {
                id,
                len,
                composing,
                secure,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.input_state = Some(InputMirrorState {
                        len: *len,
                        composing: *composing,
                        secure: *secure,
                    });
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::ScrollContent { id, w, h } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.scroll_content = Some([*w, *h]);
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Modal {
                id,
                presented,
                animation,
                presentation,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.modal_state = Some(ModalMirrorState {
                        presented: *presented,
                        animation: animation.clone(),
                        presentation: presentation.clone(),
                    });
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
            Op::Placeholder {
                id,
                control,
                reason,
            } => {
                if let Some(node) = self.state.nodes.get_mut(id) {
                    node.placeholder = Some(PlaceholderInfo {
                        control: control.clone(),
                        reason: reason.clone(),
                    });
                    node.last_change_seq = seq;
                    node.last_change_batch = Some(batch);
                }
            }
        }
    }
}
