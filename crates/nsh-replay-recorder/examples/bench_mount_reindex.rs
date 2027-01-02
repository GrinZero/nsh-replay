use std::sync::Arc;
use std::time::Instant;

use nsh_replay_protocol::{NodeStyle, PointerEventsMode, PrivacyLevel, ViewKindTag};
use nsh_replay_recorder::{
    ManualClock, NodeRegistration, RecorderConfig, SessionRecorderV3, StandbyMode,
};

fn build_tree_nodes(count: u32, max_depth: u32) -> Vec<NodeRegistration> {
    let mut nodes = Vec::with_capacity(count as usize);
    // Create chains of depth `max_depth` branching from root 0.
    // Root node 0 has parent None.
    // For i in 1..count: if (i - 1) % max_depth == 0 -> parent is Some(0), else Some(i - 1).
    for i in 0..count {
        let parent = if i == 0 {
            None
        } else if (i - 1) % max_depth == 0 {
            Some(0)
        } else {
            Some(i - 1)
        };
        let own_privacy = if i > 0 && i % 250 == 0 {
            Some(PrivacyLevel::MaskSubtree)
        } else if i % 3 == 0 {
            Some(PrivacyLevel::SafeStatic)
        } else {
            Some(PrivacyLevel::MaskText)
        };
        nodes.push(NodeRegistration {
            surface_id: 1,
            node_id: i,
            generation: 1,
            parent,
            view_kind: ViewKindTag::View,
            role_code: Some("view".to_string()),
            raw_test_id: Some("chat-root".to_string()),
            own_privacy,
            frame: [0.0, (i as f32) * 2.0, 320.0, 24.0],
            style: NodeStyle::default(),
            raw_text: if i % 5 == 0 {
                Some("Send".to_string())
            } else {
                None
            },
            text_style: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        });
    }
    nodes
}

fn bench_size(count: u32, max_depth: u32) {
    let nodes = build_tree_nodes(count, max_depth);
    let clock = Arc::new(ManualClock::new(1_000));
    let cfg = RecorderConfig {
        start_active: false,
        standby_mode: StandbyMode::RegistryReady,
        queue_capacity: 65_536,
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock);

    let t0 = Instant::now();
    for node in nodes {
        rec.register_node(node);
    }
    let mount_elapsed = t0.elapsed();

    let t1 = Instant::now();
    let epoch = rec.start_capture();
    let start_elapsed = t1.elapsed();

    assert_eq!(epoch, 2);
    let _ = rec.finish();

    println!(
        "nodes={count:5} depth={max_depth:3} | register_node={:8.3} ms | start_capture={:8.3} ms",
        mount_elapsed.as_secs_f64() * 1_000.0,
        start_elapsed.as_secs_f64() * 1_000.0,
    );
}

fn main() {
    for &n in &[1_000, 2_000, 5_000] {
        bench_size(n, 32);
    }
    bench_size(20_000, 128);
}
