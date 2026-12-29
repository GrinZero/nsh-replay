use std::sync::Arc;

use nsh_core::{
    ApproxTextEngine, Core, Op as CoreOp, Points, Prop, ROOT_ID, Style, StylePatch, StyleValue,
    Tag, geometry::Size,
};
use nsh_engine::MountSink;
use nsh_replay_protocol::{
    ContainerEncoding, ContainerError, DEFAULT_ZSTD_LEVEL, EventPayload, GapCode, ImportLimits,
    IntegrityStatus, MarkCode, MarkNamespace, MirrorReducer, NSHR_HEADER_LEN, NSHR_MAGIC, Op,
    PointerPhase, PrivacyLevel, ValidationError, decode_any_trace_bytes, decode_nshrec_zst,
    encode_nshrec_zst, encode_nshrec_zst_with_encoding, validate_trace_bytes, validate_trace_file,
};

use crate::{
    ManualClock, NoopMountSink, ObservingMountSink, RecorderConfig, SessionRecorder,
};

fn size_pt(w: f32, h: f32) -> Size<Points> {
    Size {
        width: Points(w),
        height: Points(h),
    }
}

fn make_style(props: &[(&str, StyleValue<'_>)]) -> Box<Style> {
    let mut s = Style::default();
    for (k, v) in props {
        s.set(k, *v).expect("valid nsh style prop");
    }
    Box::new(s)
}

fn set_style(core: &mut Core<ApproxTextEngine>, id: u32, props: &[(&str, StyleValue<'_>)]) {
    core.apply(CoreOp::SetStyle {
        id,
        style: make_style(props),
        patch: StylePatch::default(),
    })
    .expect("apply SetStyle");
}

#[test]
fn a01_concurrent_requests_and_real_nsh_core_observing_sink() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(
        RecorderConfig {
            session_id: "sess_test_a01".to_string(),
            ..Default::default()
        },
        clock.clone(),
    );
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone());

    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));
    core.set_tree_order_tracking(true);

    // Mount root container + send button
    core.apply(CoreOp::Create {
        id: 10,
        tag: Tag::View,
    })
    .unwrap();
    set_style(
        &mut core,
        10,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(844.0)),
            ("backgroundColor", StyleValue::Str("#0F172AFF")),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 10,
        before: None,
    })
    .unwrap();
    let b1 = sink.submit_observed(core.commit().expect("initial batch")).unwrap();
    clock.advance_ms(16);
    recorder.record_applied(&[b1]);

    // Send request #1 then #2, then let #2 return first (A01)
    clock.advance_ms(500);
    recorder.record_mark(MarkNamespace::Chat, MarkCode::Send, Some(1));
    recorder.record_mark(MarkNamespace::Agent, MarkCode::RequestStart, Some(1));

    clock.advance_ms(200);
    recorder.record_mark(MarkNamespace::Chat, MarkCode::Send, Some(2));
    recorder.record_mark(MarkNamespace::Agent, MarkCode::RequestStart, Some(2));

    // Request #2 produces first_output + UI commit BEFORE request #1
    clock.advance_ms(300);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::FirstOutput, Some(2));
    core.apply(CoreOp::Create {
        id: 20,
        tag: Tag::View,
    })
    .unwrap();
    set_style(
        &mut core,
        20,
        &[
            ("width", StyleValue::Number(240.0)),
            ("height", StyleValue::Number(48.0)),
            ("backgroundColor", StyleValue::Str("#1E293BFF")),
            ("borderRadius", StyleValue::Number(14.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: 10,
        child: 20,
        before: None,
    })
    .unwrap();
    let b2 = sink.submit_observed(core.commit().expect("req2 commit")).unwrap();
    clock.advance_ms(12);
    recorder.record_applied(&[b2]);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::Finish, Some(2));

    // Request #1 returns later
    clock.advance_ms(400);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::FirstOutput, Some(1));
    core.apply(CoreOp::Create {
        id: 21,
        tag: Tag::View,
    })
    .unwrap();
    set_style(
        &mut core,
        21,
        &[
            ("width", StyleValue::Number(260.0)),
            ("height", StyleValue::Number(60.0)),
            ("backgroundColor", StyleValue::Str("#1E293BFF")),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: 10,
        child: 21,
        before: None,
    })
    .unwrap();
    let b3 = sink.submit_observed(core.commit().expect("req1 commit")).unwrap();
    clock.advance_ms(12);
    recorder.record_applied(&[b3]);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::Finish, Some(1));

    let trace = recorder.finish().unwrap();
    assert_eq!(trace.integrity.status, IntegrityStatus::Complete);
    assert_eq!(*sink.inner().received_batches.lock().unwrap(), 3);
    validate_trace_file(&trace, ImportLimits::default()).expect("valid trace");

    // Verify request #2's first_output & finish occur strictly before request #1's first_output
    let marks: Vec<(MarkCode, Option<u32>)> = trace
        .events
        .iter()
        .filter_map(|e| match e.payload {
            EventPayload::Mark { code, request, .. } => Some((code, request)),
            _ => None,
        })
        .collect();
    let r2_first = marks
        .iter()
        .position(|m| *m == (MarkCode::FirstOutput, Some(2)))
        .unwrap();
    let r2_finish = marks
        .iter()
        .position(|m| *m == (MarkCode::Finish, Some(2)))
        .unwrap();
    let r1_first = marks
        .iter()
        .position(|m| *m == (MarkCode::FirstOutput, Some(1)))
        .unwrap();
    assert!(r2_first < r2_finish && r2_finish < r1_first);
}

#[test]
fn a02_reverse_seek_after_delete_matches_forward_playback() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone())
        .with_auto_applied(true);

    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));
    core.apply(CoreOp::Create {
        id: 2,
        tag: Tag::View,
    })
    .unwrap();
    set_style(
        &mut core,
        2,
        &[
            ("width", StyleValue::Number(300.0)),
            ("height", StyleValue::Number(200.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Create {
        id: 3,
        tag: Tag::View,
    })
    .unwrap();
    set_style(
        &mut core,
        3,
        &[
            ("width", StyleValue::Number(120.0)),
            ("height", StyleValue::Number(40.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: 2,
        child: 3,
        before: None,
    })
    .unwrap();
    sink.submit(core.commit().unwrap());

    clock.advance_ms(1_000);
    // Delete node 3
    core.apply(CoreOp::Remove {
        parent: 2,
        child: 3,
    })
    .unwrap();
    core.apply(CoreOp::Release { id: 3 }).unwrap();
    sink.submit(core.commit().unwrap());

    let trace = recorder.finish().unwrap();

    // Forward replay up to before deletion (seq where node 3 exists)
    let before_delete_idx = trace
        .events
        .iter()
        .position(|e| {
            matches!(&e.payload, EventPayload::Commit { ops, .. } if ops.iter().any(|op| matches!(op, Op::Delete { id: 3 })))
        })
        .expect("delete commit")
        - 1;

    let mut forward_before = MirrorReducer::new(trace.root, 1, trace.viewport.clone());
    for ev in &trace.events[..=before_delete_idx] {
        forward_before.apply_event(ev);
    }
    assert!(forward_before.state().nodes.contains_key(&3));

    // Replay all the way to end (node 3 deleted)
    let mut forward_end = MirrorReducer::new(trace.root, 1, trace.viewport.clone());
    for ev in &trace.events {
        forward_end.apply_event(ev);
    }
    assert!(!forward_end.state().nodes.contains_key(&3));

    // Reconstruct back at before_delete_idx using nearest checkpoint <= target
    let cp_idx = trace.events[..=before_delete_idx]
        .iter()
        .rposition(|e| matches!(e.payload, EventPayload::Checkpoint { .. }));
    let mut seek_back = match cp_idx {
        Some(idx) => {
            let EventPayload::Checkpoint { state, .. } = &trace.events[idx].payload else {
                unreachable!()
            };
            let mut r = MirrorReducer::from_state((**state).clone());
            for ev in &trace.events[(idx + 1)..=before_delete_idx] {
                r.apply_event(ev);
            }
            r
        }
        None => {
            let mut r = MirrorReducer::new(trace.root, 1, trace.viewport.clone());
            for ev in &trace.events[..=before_delete_idx] {
                r.apply_event(ev);
            }
            r
        }
    };
    assert_eq!(seek_back.state(), forward_before.state());
    // Now advance again to end
    for ev in &trace.events[(before_delete_idx + 1)..] {
        seek_back.apply_event(ev);
    }
    assert_eq!(seek_back.state(), forward_end.state());
}

#[test]
fn a04_zero_secret_leakage_across_text_input_image_and_mask_subtree_taps() {
    const SECRET: &str = "CANARY_SECRET_TOKEN_987654321_XYZ";
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone())
        .with_auto_applied(true);

    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));

    // SafeStatic header text (allowed) vs default-masked message text (secret)
    core.apply(CoreOp::Create {
        id: 10,
        tag: Tag::Text,
    })
    .unwrap();
    core.apply(CoreOp::SetProp {
        id: 10,
        prop: Prop::TestId(Some(Arc::from("nsh-replay:safe-static"))),
    })
    .unwrap();
    core.apply(CoreOp::CreateText {
        id: 11,
        text: "Super-LOOI".to_string(),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: 10,
        child: 11,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 10,
        before: None,
    })
    .unwrap();

    // User message containing secret (default MaskText)
    core.apply(CoreOp::Create {
        id: 20,
        tag: Tag::Text,
    })
    .unwrap();
    core.apply(CoreOp::CreateText {
        id: 21,
        text: format!("My secret is {SECRET} https://example.com/{SECRET}"),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: 20,
        child: 21,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 20,
        before: None,
    })
    .unwrap();

    // Input containing secret
    core.apply(CoreOp::Create {
        id: 30,
        tag: Tag::Input,
    })
    .unwrap();
    core.apply(CoreOp::SetProp {
        id: 30,
        prop: Prop::Value(format!("draft {SECRET}")),
    })
    .unwrap();
    core.apply(CoreOp::SetProp {
        id: 30,
        prop: Prop::Placeholder(format!("placeholder {SECRET}")),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 30,
        before: None,
    })
    .unwrap();

    // Sensitive MaskSubtree container with an inner secret text child + inner button
    core.apply(CoreOp::Create {
        id: 40,
        tag: Tag::View,
    })
    .unwrap();
    core.apply(CoreOp::SetProp {
        id: 40,
        prop: Prop::TestId(Some(Arc::from("nsh-replay:mask-subtree"))),
    })
    .unwrap();
    set_style(
        &mut core,
        40,
        &[
            ("position", StyleValue::Str("absolute")),
            ("left", StyleValue::Number(20.0)),
            ("top", StyleValue::Number(300.0)),
            ("width", StyleValue::Number(200.0)),
            ("height", StyleValue::Number(100.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 40,
        before: None,
    })
    .unwrap();

    core.apply(CoreOp::Create {
        id: 41,
        tag: Tag::Text,
    })
    .unwrap();
    // Even if inner child asks for safe-static, MaskSubtree > SafeStatic strips it!
    core.apply(CoreOp::SetProp {
        id: 41,
        prop: Prop::TestId(Some(Arc::from("nsh-replay:safe-static"))),
    })
    .unwrap();
    core.apply(CoreOp::CreateText {
        id: 42,
        text: format!("Super-LOOI {SECRET}"),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: 41,
        child: 42,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: 40,
        child: 41,
        before: None,
    })
    .unwrap();

    sink.submit(core.commit().unwrap());

    // Tap inside sensitive subtree at fine coordinate (53.2, 319.7) on inner child 41
    clock.advance_ms(100);
    recorder.record_tap(53.2, 319.7, Some(41));

    // Direct input state helper must also strip secret
    clock.advance_ms(100);
    recorder.record_input_state(30, SECRET, true, true);

    let trace = recorder.finish().unwrap();
    let json = serde_json::to_string(&trace).unwrap();

    // 1. Canary secret MUST NOT appear anywhere in serialized file
    assert!(
        !json.contains(SECRET),
        "secret leaked into trace JSON!"
    );

    // 2. SafeStatic allowlisted label WAS preserved
    assert!(json.contains("Super-LOOI"));

    // 3. Inner child 41 of MaskSubtree was stripped from ops and mirror
    let last_cp = trace
        .events
        .iter()
        .rev()
        .find_map(|e| match &e.payload {
            EventPayload::Checkpoint { state, .. } => Some(state),
            _ => None,
        })
        .expect("checkpoint");
    assert!(last_cp.nodes.contains_key(&40));
    assert_eq!(last_cp.nodes[&40].privacy, PrivacyLevel::MaskSubtree);
    assert!(!last_cp.nodes.contains_key(&41));

    // 4. Tap inside MaskSubtree stripped inner target 41 and fine coords (53.2, 319.7)
    let tap = trace
        .events
        .iter()
        .find_map(|e| match e.payload {
            EventPayload::Tap {
                x,
                y,
                target,
                masked,
            } => Some((x, y, target, masked)),
            _ => None,
        })
        .expect("tap event");
    assert!(tap.3, "tap must be marked masked");
    assert_eq!(tap.2, Some(40), "target must collapse to MaskSubtree outer container");
    assert_eq!((tap.0, tap.1), (120.0, 350.0), "fine coords must snap to outer box center");
}

#[test]
fn a05_gap_stops_delta_application_and_truncation_is_rejected() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(
        RecorderConfig {
            queue_capacity: 4,
            ..Default::default()
        },
        clock.clone(),
    );

    // Initial valid batch
    recorder.record_commit_ops(
        vec![
            Op::Create {
                id: 2,
                kind: nsh_replay_protocol::ViewKindTag::View,
                privacy: PrivacyLevel::MaskText,
                generation: 1,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
        0,
    );

    clock.advance_ms(500);
    // Inject overflow gap
    recorder.record_gap(GapCode::Overflow, 12);

    clock.advance_ms(500);
    // Subsequent commit in the SAME corrupted epoch MUST NOT be silently applied to mirror!
    recorder.record_commit_ops(
        vec![
            Op::Create {
                id: 99,
                kind: nsh_replay_protocol::ViewKindTag::View,
                privacy: PrivacyLevel::MaskText,
                generation: 2,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 99,
                before: None,
            },
        ],
        0,
    );

    let trace = recorder.finish().unwrap();
    assert_eq!(trace.integrity.status, IntegrityStatus::PartialGap);
    assert_eq!(trace.integrity.gap_count, 1);

    // Replay confirms node 99 never entered mirror after gap
    let mut reducer = MirrorReducer::new(trace.root, 1, trace.viewport.clone());
    for ev in &trace.events {
        reducer.apply_event(ev);
    }
    assert!(reducer.is_corrupted());
    assert!(!reducer.state().nodes.contains_key(&99));

    // Truncated bytes must be rejected
    let bytes = serde_json::to_vec(&trace).unwrap();
    let truncated = &bytes[..bytes.len() / 2];
    let err = validate_trace_bytes(truncated, ImportLimits::default()).unwrap_err();
    assert!(matches!(err, ValidationError::TruncatedOrInvalidJson(_)));

    // Tampered events array (dropped last event without updating integrity) must fail checksum/count
    let mut tampered = trace.clone();
    tampered.events.pop();
    let tampered_err = validate_trace_file(&tampered, ImportLimits::default()).unwrap_err();
    assert!(matches!(
        tampered_err,
        ValidationError::EventCountMismatch { .. } | ValidationError::ChecksumMismatch { .. }
    ));
}

#[test]
fn ring_buffer_evicts_old_checkpoint_intervals_over_5_min() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(
        RecorderConfig {
            checkpoint_interval_us: 15_000_000, // 15s
            max_duration_us: 300_000_000,       // 5 min
            ..Default::default()
        },
        clock.clone(),
    );

    // Emit one commit every 20 seconds for 400 seconds (> 5 min)
    for i in 0..21u32 {
        clock.set_us(i as u64 * 20_000_000);
        let id = 100 + i;
        recorder.record_commit_ops(
            vec![
                Op::Create {
                    id,
                    kind: nsh_replay_protocol::ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: i + 1,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
            0,
        );
    }

    let trace = recorder.finish().unwrap();
    assert!(
        trace.integrity.evicted_checkpoints > 0,
        "expected old checkpoint intervals to be evicted past 5 min window"
    );
    assert!(
        trace.time_range.duration_us <= 320_000_000,
        "retained duration should stay bounded near 5 minutes (got {} us)",
        trace.time_range.duration_us
    );
    // First retained event after eviction must be a self-contained Checkpoint!
    assert!(
        matches!(
            trace.events.first().map(|e| &e.payload),
            Some(EventPayload::Checkpoint { .. })
        ),
        "head after eviction must start with a checkpoint so it can independently recover"
    );
    validate_trace_file(&trace, ImportLimits::default()).expect("evicted trace stays valid");
}

#[test]
fn a07_lifecycle_stop_discard_and_atomic_export() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());
    recorder.record_viewport(390.0, 844.0, [47.0, 0.0, 0.0, 0.0]);
    // Background -> stop capture
    recorder.pause_or_stop_capture();
    clock.advance_ms(500);
    // Subsequent background events must not enter trace
    recorder.record_mark(MarkNamespace::System, MarkCode::Error, None);
    let preview = recorder.preview_snapshot().unwrap();
    assert_eq!(preview.events.len(), 1);

    // Discard clears buffer
    recorder.discard();
    let after_discard = recorder.finish().unwrap();
    assert!(after_discard.events.is_empty());

    // Atomic export test
    let tmp = std::env::temp_dir().join(format!(
        "nsh-replay-atomic-test-{}.nshrec.json",
        std::process::id()
    ));
    SessionRecorder::export_atomic(&preview, &tmp).expect("atomic export");
    let raw = std::fs::read(&tmp).expect("read exported file");
    let (parsed, _) = validate_trace_bytes(&raw, ImportLimits::default()).expect("valid exported");
    assert_eq!(parsed.events.len(), 1);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn cull_remount_same_node_id_keeps_distinct_lifecycle_identity() {
    // NSH 0.11+ core/cull.rs may Remove+Delete a node and later Create+Insert the same NodeId.
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());

    // First lifecycle of NodeId 77
    recorder.record_commit_ops(
        vec![
            Op::Create {
                id: 77,
                kind: nsh_replay_protocol::ViewKindTag::View,
                privacy: PrivacyLevel::MaskText,
                generation: 1,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 77,
                before: None,
            },
            Op::Frame {
                id: 77,
                x: 0.0,
                y: 100.0,
                w: 300.0,
                h: 60.0,
            },
        ],
        0,
    );

    // Culled (removed & deleted)
    clock.advance_ms(500);
    recorder.record_commit_ops(vec![Op::Remove { id: 77 }, Op::Delete { id: 77 }], 0);

    // Remounted with same NodeId 77 at a new position (distinct created_seq & gen!)
    clock.advance_ms(500);
    recorder.record_commit_ops(
        vec![
            Op::Create {
                id: 77,
                kind: nsh_replay_protocol::ViewKindTag::View,
                privacy: PrivacyLevel::MaskText,
                generation: 2,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 77,
                before: None,
            },
            Op::Frame {
                id: 77,
                x: 0.0,
                y: 420.0,
                w: 300.0,
                h: 60.0,
            },
        ],
        0,
    );

    let trace = recorder.finish().unwrap();
    validate_trace_file(&trace, ImportLimits::default()).expect("cull remount is valid");

    // Verify lifecycle identity (surface, epoch, id, created_seq) differs between first & second mount
    let mut first_life = None;
    let mut second_life = None;
    let mut reducer = MirrorReducer::new(trace.root, 1, trace.viewport.clone());
    for ev in &trace.events {
        reducer.apply_event(ev);
        if let Some(node) = reducer.state().nodes.get(&77) {
            let key = (ev.base.surface, ev.base.epoch, node.id, node.created_seq, node.generation);
            if first_life.is_none() {
                first_life = Some(key);
            } else if first_life != Some(key) {
                second_life = Some(key);
            }
        }
    }
    let first = first_life.expect("first mount");
    let second = second_life.expect("second mount after cull");
    assert_ne!(first.3, second.3, "created_seq must distinguish culled remount");
    assert_ne!(first.4, second.4, "gen must increment on remount");
}

#[test]
fn zst_container_roundtrip_and_corruption_rejection() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());
    recorder.record_commit_ops(
        vec![
            Op::Create {
                id: 10,
                kind: nsh_replay_protocol::ViewKindTag::View,
                privacy: PrivacyLevel::MaskText,
                generation: 1,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
            Op::Frame {
                id: 10,
                x: 0.0,
                y: 0.0,
                w: 390.0,
                h: 844.0,
            },
        ],
        0,
    );
    clock.advance_ms(40);
    recorder.record_pointer(120.0, 220.0, PointerPhase::Move, Some(10));
    clock.advance_ms(40);
    recorder.record_tap(120.0, 220.0, Some(10));
    let trace = recorder.finish().unwrap();

    // 1. JSON + Zstd container round-trip
    let encoded = encode_nshrec_zst(&trace, DEFAULT_ZSTD_LEVEL).expect("encode .nshrec.zst");
    assert_eq!(&encoded[0..4], &NSHR_MAGIC);
    let (decoded, header, report) =
        decode_nshrec_zst(&encoded, ImportLimits::default()).expect("decode .nshrec.zst");
    assert_eq!(header.encoding, ContainerEncoding::Json);
    assert_eq!(decoded, trace);
    assert_eq!(report.event_count, trace.events.len());

    // 2. MessagePack + Zstd container round-trip
    let encoded_mp = encode_nshrec_zst_with_encoding(
        &trace,
        ContainerEncoding::MessagePack,
        DEFAULT_ZSTD_LEVEL,
    )
    .expect("encode msgpack+zst");
    let (decoded_mp, header_mp, _) =
        decode_nshrec_zst(&encoded_mp, ImportLimits::default()).expect("decode msgpack+zst");
    assert_eq!(header_mp.encoding, ContainerEncoding::MessagePack);
    assert_eq!(decoded_mp, trace);

    // 3. Auto-detect works for both JSON and ZST
    let (auto_trace, auto_hdr, _) =
        decode_any_trace_bytes(&encoded, ImportLimits::default()).expect("auto decode zst");
    assert!(auto_hdr.is_some());
    assert_eq!(auto_trace, trace);

    // 4. Reject invalid magic
    let mut bad_magic = encoded.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        decode_nshrec_zst(&bad_magic, ImportLimits::default()).unwrap_err(),
        ContainerError::InvalidMagic(_)
    ));

    // 5. Reject truncated payload
    let truncated = &encoded[..encoded.len() - 5];
    assert!(matches!(
        decode_nshrec_zst(truncated, ImportLimits::default()).unwrap_err(),
        ContainerError::TruncatedPayload { .. }
    ));

    // 6. Reject CRC32 tampering
    let mut bad_crc = encoded.clone();
    bad_crc[20] ^= 0xFF;
    assert!(matches!(
        decode_nshrec_zst(&bad_crc, ImportLimits::default()).unwrap_err(),
        ContainerError::Crc32Mismatch { .. }
    ));

    // 7. Reject corrupted compressed payload bytes
    let mut flipped_body = encoded.clone();
    let mid = NSHR_HEADER_LEN + (flipped_body.len() - NSHR_HEADER_LEN) / 2;
    flipped_body[mid] ^= 0x55;
    assert!(decode_nshrec_zst(&flipped_body, ImportLimits::default()).is_err());

    // 8. Reject oversized uncompressed length header (zip-bomb defense)
    let mut huge_len = encoded.clone();
    huge_len[12..16].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
    assert!(matches!(
        decode_nshrec_zst(&huge_len, ImportLimits::default()).unwrap_err(),
        ContainerError::PayloadTooLarge { .. }
    ));

    // 9. Atomic export to disk & reload
    let tmp = std::env::temp_dir().join(format!(
        "nsh-replay-zst-test-{}.nshrec.zst",
        std::process::id()
    ));
    let written = SessionRecorder::export_zst_atomic(&trace, &tmp).expect("export zst atomic");
    let raw = std::fs::read(&tmp).expect("read exported zst");
    assert_eq!(raw.len(), written);
    let (reloaded, _, _) =
        decode_nshrec_zst(&raw, ImportLimits::default()).expect("reload exported zst");
    assert_eq!(reloaded, trace);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn pointer_trail_throttling_and_mask_subtree_zero_leak() {
    let clock = Arc::new(ManualClock::new(0));
    let recorder = SessionRecorder::start_with_clock(RecorderConfig::default(), clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone())
        .with_auto_applied(true);

    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));
    // Sensitive MaskSubtree box at (20, 200, 240, 100)
    core.apply(CoreOp::Create {
        id: 40,
        tag: Tag::View,
    })
    .unwrap();
    core.apply(CoreOp::SetProp {
        id: 40,
        prop: Prop::TestId(Some(Arc::from("nsh-replay:mask-subtree"))),
    })
    .unwrap();
    set_style(
        &mut core,
        40,
        &[
            ("position", StyleValue::Str("absolute")),
            ("left", StyleValue::Number(20.0)),
            ("top", StyleValue::Number(200.0)),
            ("width", StyleValue::Number(240.0)),
            ("height", StyleValue::Number(100.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ROOT_ID,
        child: 40,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Create {
        id: 41,
        tag: Tag::View,
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: 40,
        child: 41,
        before: None,
    })
    .unwrap();
    sink.submit(core.commit().unwrap());

    // Safe move outside sensitive box -> recorded
    clock.set_us(100_000);
    assert!(recorder.record_pointer(50.0, 80.0, PointerPhase::Move, Some(ROOT_ID)));

    // Too fast (10 ms later, < 33.3 ms) -> throttled!
    clock.set_us(110_000);
    assert!(!recorder.record_pointer(60.0, 90.0, PointerPhase::Move, Some(ROOT_ID)));

    // 40 ms later -> recorded
    clock.set_us(140_000);
    assert!(recorder.record_pointer(75.0, 120.0, PointerPhase::Move, Some(ROOT_ID)));

    // Continuous Move inside MaskSubtree (by inner target AND by geometric coords) -> DROPPED!
    clock.set_us(200_000);
    assert!(!recorder.record_pointer(88.7, 234.3, PointerPhase::Move, Some(41)));
    clock.set_us(260_000);
    assert!(!recorder.record_pointer(144.2, 261.9, PointerPhase::Move, None));
    clock.set_us(320_000);
    assert!(!recorder.record_pointer(150.5, 255.5, PointerPhase::Scroll, Some(40)));

    // Discrete Down inside MaskSubtree -> snaps to outer box center (140, 250) with masked=true
    clock.set_us(380_000);
    assert!(recorder.record_pointer(88.7, 234.3, PointerPhase::Down, Some(41)));

    let trace = recorder.finish().unwrap();
    let json = serde_json::to_string(&trace).unwrap();
    assert!(!json.contains("88.7"));
    assert!(!json.contains("234.3"));
    assert!(!json.contains("144.2"));
    assert!(!json.contains("261.9"));
    assert!(!json.contains("150.5"));

    let pointers: Vec<_> = trace
        .events
        .iter()
        .filter_map(|e| match e.payload {
            EventPayload::Pointer {
                x,
                y,
                phase,
                target,
                masked,
            } => Some((x, y, phase, target, masked)),
            _ => None,
        })
        .collect();
    assert_eq!(pointers.len(), 3);
    assert_eq!(pointers[0], (50.0, 80.0, PointerPhase::Move, Some(ROOT_ID), false));
    assert_eq!(pointers[1], (75.0, 120.0, PointerPhase::Move, Some(ROOT_ID), false));
    assert_eq!(pointers[2], (140.0, 250.0, PointerPhase::Down, Some(40), true));
}
