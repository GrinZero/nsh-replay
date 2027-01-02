use std::collections::{BTreeMap, BTreeSet};

use crate::{
    BaseEventV3, BatchPrivacyNode, CoverageReport, DEFAULT_ZSTD_LEVEL, EventPayloadV3, EventSource,
    EventV3, EvidenceLevel, Fnv1a64Writer, GapCode, ImportLimits, Insets, IntegrityReport,
    IntegrityStatus, MultiSurfaceMirrorReducer, NodeStyle, OpV3, PROTOCOL_MAJOR, PROTOCOL_MINOR,
    PROTOCOL_VERSION, PointerEventsMode, PrivacyLevel, PrivacyPolicy, RedactedTextPayload,
    SpatialPrivacyIndex, SurfaceDescriptor, SurfaceKind, TimeKind, TimeRange, TraceFileV3,
    TraceImportOptions, ValidationError, ViewKindTag, ViewportState, decode_any_trace_bytes,
    decode_nshrec_zst, default_mark_dictionary, default_role_dictionary,
    default_test_id_dictionary, encode_nshrec_zst, format_checksum, import_nsh_test_trace,
    validate_trace_file,
};

fn build_v3_file(surfaces: BTreeMap<u32, SurfaceDescriptor>, events: Vec<EventV3>) -> TraceFileV3 {
    let mut hasher = Fnv1a64Writer::new();
    serde_json::to_writer(&mut hasher, &events).unwrap();
    let checksum = format_checksum(hasher.finish());

    TraceFileV3 {
        version: PROTOCOL_VERSION.to_string(),
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        session_id: "sess_test_v3".to_string(),
        app_version: "test 0.0.3".to_string(),
        platform: "Test".to_string(),
        title: "Protocol Test".to_string(),
        legacy_v2_converted: false,
        surfaces,
        time_range: TimeRange::default(),
        privacy_policy: PrivacyPolicy::default().summary(),
        mark_dictionary: default_mark_dictionary(),
        role_dictionary: default_role_dictionary(),
        test_id_dictionary: default_test_id_dictionary(),
        coverage: CoverageReport::default(),
        integrity: IntegrityReport {
            status: IntegrityStatus::Complete,
            gap_count: 0,
            lost_ops: 0,
            evicted_keyframes: 0,
            event_count: events.len(),
            events_checksum: checksum,
            segment_checksums: Vec::new(),
            stop_reason: None,
        },
        events,
    }
}

#[test]
fn password_zero_length_leakage_and_validator_rejection() {
    let policy = PrivacyPolicy {
        allow_non_sensitive_input_len: true,
        ..PrivacyPolicy::default()
    };

    // Even when allow_non_sensitive_input_len = true AND privacy level is SafeStatic (outside MaskSubtree!),
    // a secure/masked/IME input MUST short-circuit BEFORE calling raw_len_fn!
    let mut called = false;
    let res = policy.redact_input_lazy(true, false, false, PrivacyLevel::SafeStatic, None, || {
        called = true;
        Some(42)
    });
    assert!(
        !called,
        "raw_len_fn must never be invoked for secure inputs"
    );
    assert!(res.redacted);
    assert!(res.secure);
    assert_eq!(res.char_len, None);
    assert_eq!(res.state_bucket, None);

    // Verify JSON serialization omits charLen completely (never emits 0!).
    let ev_short = EventV3 {
        base: BaseEventV3 {
            seq: 1,
            surface_id: 1,
            epoch: 1,
            window_instance: 1,
            space_id: 1,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            time_kind: TimeKind::Monotonic,
            t_us: Some(1000),
            ordinal: None,
        },
        payload: EventPayloadV3::InputState {
            node_id: 4,
            generation: 1,
            redacted: res.redacted,
            secure: res.secure,
            ime_composing: res.ime_composing,
            char_len: res.char_len,
            state_bucket: res.state_bucket,
        },
    };
    let json = serde_json::to_string(&ev_short).unwrap();
    assert!(!json.contains("charLen"), "charLen must be omitted: {json}");
    assert!(
        !json.contains("stateBucket"),
        "stateBucket must be omitted: {json}"
    );

    // Validator MUST reject any redacted/secure input carrying Some(0) or Some(5).
    let mut surfaces = BTreeMap::new();
    surfaces.insert(
        1,
        SurfaceDescriptor {
            surface_id: 1,
            window_instance: 1,
            space_id: 1,
            root: 0,
            kind: SurfaceKind::MainWindow,
            label_code: "main".to_string(),
            viewport: ViewportState::default(),
        },
    );
    let leaky = EventV3 {
        base: ev_short.base,
        payload: EventPayloadV3::InputState {
            node_id: 4,
            generation: 1,
            redacted: true,
            secure: true,
            ime_composing: false,
            char_len: Some(0), // Forbidden!
            state_bucket: None,
        },
    };
    let trace = build_v3_file(surfaces, vec![leaky]);
    let err = validate_trace_file(&trace, ImportLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        ValidationError::SensitiveInputLengthLeak { .. }
    ));
}

#[test]
fn multi_surface_isolation_and_cross_surface_rejection() {
    let mut surfaces = BTreeMap::new();
    for sid in [1u32, 2u32] {
        surfaces.insert(
            sid,
            SurfaceDescriptor {
                surface_id: sid,
                window_instance: sid,
                space_id: sid,
                root: 0,
                kind: if sid == 1 {
                    SurfaceKind::MainWindow
                } else {
                    SurfaceKind::FloatingPanel
                },
                label_code: format!("win_{sid}"),
                viewport: ViewportState::default(),
            },
        );
    }

    // Both surfaces have node_id = 4 with different geometry & privacy!
    let ev1 = EventV3 {
        base: BaseEventV3 {
            seq: 1,
            surface_id: 1,
            epoch: 1,
            window_instance: 1,
            space_id: 1,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            time_kind: TimeKind::Monotonic,
            t_us: Some(10),
            ordinal: None,
        },
        payload: EventPayloadV3::RegisterNode {
            node_id: 4,
            generation: 1,
            parent: Some(0),
            view_kind: ViewKindTag::Button,
            role_code: Some("button".to_string()),
            test_id_code: Some("send-btn".to_string()),
            privacy: PrivacyLevel::SafeStatic,
            frame: [10.0, 20.0, 80.0, 36.0],
            style: NodeStyle::default(),
            text: Some(RedactedTextPayload {
                display: "Send".to_string(),
                masked: false,
                char_len: None,
                style: None,
            }),
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        },
    };

    let ev2 = EventV3 {
        base: BaseEventV3 {
            seq: 2,
            surface_id: 2,
            epoch: 1,
            window_instance: 2,
            space_id: 2,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            time_kind: TimeKind::Monotonic,
            t_us: Some(20),
            ordinal: None,
        },
        payload: EventPayloadV3::RegisterNode {
            node_id: 4,
            generation: 1,
            parent: Some(0),
            view_kind: ViewKindTag::View,
            role_code: Some("sensitive_vault".to_string()),
            test_id_code: Some("vault-card".to_string()),
            privacy: PrivacyLevel::MaskSubtree,
            frame: [0.0, 0.0, 300.0, 140.0],
            style: NodeStyle::default(),
            text: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        },
    };

    let trace = build_v3_file(surfaces.clone(), vec![ev1.clone(), ev2.clone()]);
    let report = validate_trace_file(&trace, ImportLimits::default()).unwrap();
    assert_eq!(report.surface_count, 2);

    let mut reducer = MultiSurfaceMirrorReducer::from_descriptors(&surfaces, 1);
    for ev in &trace.events {
        reducer.apply_event(ev);
    }
    assert_eq!(
        reducer.surface(1).unwrap().nodes[&4].frame,
        [10.0, 20.0, 80.0, 36.0]
    );
    assert_eq!(
        reducer.surface(2).unwrap().nodes[&4].frame,
        [0.0, 0.0, 300.0, 140.0]
    );
    assert_eq!(
        reducer.surface(1).unwrap().nodes[&4].privacy,
        PrivacyLevel::SafeStatic
    );
    assert_eq!(
        reducer.surface(2).unwrap().nodes[&4].privacy,
        PrivacyLevel::MaskSubtree
    );

    // Spatial privacy index must also isolate surfaces: tapping (50, 50) on surface 1 is NOT masked,
    // while tapping (50, 50) on surface 2 IS masked by surface 2's vault node #4!
    let mut spi = SpatialPrivacyIndex::new();
    spi.upsert_node(
        1,
        1,
        4,
        Some(0),
        PrivacyLevel::SafeStatic,
        [10.0, 20.0, 80.0, 36.0],
    );
    spi.upsert_node(
        2,
        1,
        4,
        Some(0),
        PrivacyLevel::MaskSubtree,
        [0.0, 0.0, 300.0, 140.0],
    );
    let (_, _, _, m1) = spi.redact_tap(1, 1, 50.0, 30.0, Some(4));
    let (rx2, ry2, rt2, m2) = spi.redact_tap(2, 1, 50.0, 30.0, Some(4));
    assert!(!m1);
    assert!(m2);
    assert_eq!(rt2, Some(4));
    assert_eq!((rx2, ry2), (150.0, 70.0));

    // Cross-surface parent reference must be rejected by validator:
    // Node #99 exists only on surface 1; surface 2 tries to attach child #5 to parent #99.
    let ev_bad = EventV3 {
        base: BaseEventV3 {
            seq: 3,
            surface_id: 2,
            epoch: 1,
            window_instance: 2,
            space_id: 2,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            time_kind: TimeKind::Monotonic,
            t_us: Some(30),
            ordinal: None,
        },
        payload: EventPayloadV3::RegisterNode {
            node_id: 5,
            generation: 1,
            parent: Some(99),
            view_kind: ViewKindTag::View,
            role_code: None,
            test_id_code: None,
            privacy: PrivacyLevel::MaskText,
            frame: [0.0, 0.0, 10.0, 10.0],
            style: NodeStyle::default(),
            text: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        },
    };
    let bad_trace = build_v3_file(surfaces, vec![ev1, ev2, ev_bad]);
    let err = validate_trace_file(&bad_trace, ImportLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        ValidationError::InvalidParentReference { .. }
    ));
}

#[test]
fn trace_import_redacts_secrets_and_is_password_length_invariant() {
    let make_trace = |pwd: &str| {
        let mut s = [
            "── mount: 6 items",
            "   Create { id: 2, kind: View }",
            "   Insert { parent: 0, child: 2, before: None }",
            "   Create { id: 4, kind: Input }",
            "   Insert { parent: 2, child: 4, before: None }",
            "   Frame { id: 4, x: 16, y: 120, w: 358, h: 40 }",
            "   Input { id: 4, secure: true }",
            "── press(id:send, 25, 30): 1 items",
            "   Text { id: 8, text: \"CANARY_SECRET_BODY_999\", content: 390x17 @ 0,0 }",
            "",
        ]
        .join("\n");
        // Simulate per-character `type(...)` steps with plaintext & edit count
        let mut acc = String::new();
        for (i, ch) in pwd.chars().enumerate() {
            acc.push(ch);
            s.push_str(&format!(
                "── type(id:field, \"{pwd}\"): 1 items\n   InputValue {{ id: 4, text: \"{acc}\", count: {} }}\n",
                i + 1
            ));
        }
        s
    };

    let t_short = make_trace("a");
    let t_long = make_trace("SUPER_SECRET_PASSWORD_1234567890_XYZ");

    let (v3_short, rep_short) =
        import_nsh_test_trace(&t_short, TraceImportOptions::default()).unwrap();
    let (v3_long, rep_long) =
        import_nsh_test_trace(&t_long, TraceImportOptions::default()).unwrap();

    assert!(rep_short.redacted_input_items >= 2);
    assert!(rep_long.redacted_input_items > rep_short.redacted_input_items);

    let json_short = serde_json::to_string(&v3_short).unwrap();
    let json_long = serde_json::to_string(&v3_long).unwrap();

    // ZERO plaintext leakage
    assert!(!json_short.contains("CANARY_SECRET_BODY_999"));
    assert!(!json_long.contains("SUPER_SECRET_PASSWORD"));
    assert!(!json_long.contains("id:field"));
    assert!(!json_long.contains("id:send"));

    // Differential zero-password-length guarantee: exact byte-for-byte match!
    assert_eq!(
        json_short, json_long,
        "Short and long password trace imports must produce byte-identical v3 JSON!"
    );

    // Must pass full v3 validation & container roundtrip!
    let report = validate_trace_file(&v3_long, ImportLimits::default()).unwrap();
    assert_eq!(report.gap_count, 0);

    let zst = encode_nshrec_zst(&v3_long, DEFAULT_ZSTD_LEVEL).unwrap();
    let (decoded, header, _) = decode_nshrec_zst(&zst, ImportLimits::default()).unwrap();
    assert_eq!(header.major, PROTOCOL_MAJOR as u16);
    assert_eq!(decoded, v3_long);
}

#[test]
fn trace_import_handles_count_mismatch_and_escapes() {
    let raw = "\x1b[32m── mount: 2 items\x1b[0m\r\n\
               \x20\x20\x20Create { id: 4, kind: View }\r\n\
               \x20\x20\x20Frame { id: 4, x: 0, y: 0, w: 200, h: 100 }\r\n\
               ── press(id:glass): 3 items\r\n\
               \x20\x20\x20Text { id: 8, text: \"escaped \\\"quote\\\" {braces}\", content: 100x20 @ 0,0 }\r\n";

    let (trace, report) = import_nsh_test_trace(raw, TraceImportOptions::default()).unwrap();
    assert_eq!(report.batches_parsed, 2);
    assert_eq!(report.gaps_emitted, 1);
    assert!(trace.events.iter().any(|e| matches!(
        e.payload,
        EventPayloadV3::Gap {
            reason: GapCode::TraceParseIsolation,
            ..
        }
    )));
    let json = serde_json::to_string(&trace).unwrap();
    assert!(!json.contains("escaped"));
    validate_trace_file(&trace, ImportLimits::default()).unwrap();
}

#[test]
fn legacy_v2_archives_upgrade_safely_and_strip_input_lengths() {
    // Load the real frozen v2 macOS recording in repo root if present
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let v2_zst_path = root.join("real-macos-demo.nshrec.zst");
    if v2_zst_path.exists() {
        let bytes = std::fs::read(&v2_zst_path).unwrap();
        let (v3, header, report) = decode_any_trace_bytes(&bytes, ImportLimits::default()).unwrap();
        assert_eq!(header.unwrap().major, 2);
        assert!(report.upgraded_from_v2);
        assert!(v3.legacy_v2_converted);
        assert_eq!(v3.major, PROTOCOL_MAJOR);
        // Verify ZERO input char_len survived the v2 -> v3 upgrade!
        for ev in &v3.events {
            if let EventPayloadV3::TraceBatch { ops, .. } = &ev.payload {
                for op in ops {
                    if let OpV3::Input {
                        redacted, char_len, ..
                    } = op
                    {
                        assert!(*redacted);
                        assert_eq!(*char_len, None);
                    }
                }
            }
        }
    }
}

#[test]
fn insets_effective_bottom_never_double_adds() {
    let insets = Insets {
        safe_area: [47.0, 0.0, 34.0, 0.0],
        keyboard: [0.0, 0.0, 302.0, 0.0],
    };
    assert_eq!(insets.effective_bottom(), 302.0);

    let no_kb = Insets {
        safe_area: [47.0, 0.0, 34.0, 0.0],
        keyboard: [0.0, 0.0, 0.0, 0.0],
    };
    assert_eq!(no_kb.effective_bottom(), 34.0);
}

fn make_base_event(seq: u64, surface_id: u32, epoch: u32) -> BaseEventV3 {
    BaseEventV3 {
        seq,
        surface_id,
        epoch,
        window_instance: surface_id,
        space_id: surface_id,
        source: EventSource::TsxL1,
        evidence: EvidenceLevel::Observed,
        time_kind: TimeKind::Monotonic,
        t_us: Some(seq * 100),
        ordinal: None,
    }
}

fn make_register_node(seq: u64, surface_id: u32, node_id: u32, parent: Option<u32>) -> EventV3 {
    EventV3 {
        base: make_base_event(seq, surface_id, 1),
        payload: EventPayloadV3::RegisterNode {
            node_id,
            generation: 1,
            parent,
            view_kind: ViewKindTag::View,
            role_code: None,
            test_id_code: None,
            privacy: PrivacyLevel::MaskText,
            frame: [0.0, 0.0, 100.0, 20.0],
            style: NodeStyle::default(),
            text: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        },
    }
}

fn make_single_surface() -> BTreeMap<u32, SurfaceDescriptor> {
    let mut surfaces = BTreeMap::new();
    surfaces.insert(
        1,
        SurfaceDescriptor {
            surface_id: 1,
            window_instance: 1,
            space_id: 1,
            root: 0,
            kind: SurfaceKind::MainWindow,
            label_code: "main".to_string(),
            viewport: ViewportState::default(),
        },
    );
    surfaces
}

#[test]
fn topology_deep_chain_128_valid_and_129_rejected() {
    let surfaces = make_single_surface();

    // Depth 128: root(0) + 127 children (1..=127)
    let events_128: Vec<EventV3> = (1u32..=127)
        .map(|i| make_register_node(u64::from(i), 1, i, Some(i - 1)))
        .collect();
    let trace_128 = build_v3_file(surfaces.clone(), events_128.clone());
    let report = validate_trace_file(&trace_128, ImportLimits::default()).unwrap();
    assert_eq!(report.max_nodes_seen, 128);
    assert_eq!(report.max_depth_seen, 128);

    // Depth 129: adding node 128 under 127 must fail at seq 128
    let mut events_129 = events_128;
    events_129.push(make_register_node(128, 1, 128, Some(127)));
    let trace_129 = build_v3_file(surfaces, events_129);
    let err = validate_trace_file(&trace_129, ImportLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::TreeDepthExceeded {
                depth: 129,
                limit: 128,
                seq: 128
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_reparenting_cycle_and_subtree_depth_checks() {
    let surfaces = make_single_surface();

    // Cycle via UpdateNode: 0 <- 1 <- 2 <- 3, then reparent 1 -> 3
    let cycle_events = vec![
        make_register_node(1, 1, 1, Some(0)),
        make_register_node(2, 1, 2, Some(1)),
        make_register_node(3, 1, 3, Some(2)),
        EventV3 {
            base: make_base_event(4, 1, 1),
            payload: EventPayloadV3::UpdateNode {
                node_id: 1,
                generation: 1,
                parent: Some(Some(3)),
                frame: None,
                style: None,
                text: None,
                scroll_content: None,
                modal: None,
                privacy: None,
                pointer_events: None,
            },
        },
    ];
    let err = validate_trace_file(
        &build_v3_file(surfaces.clone(), cycle_events),
        ImportLimits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::CycleDetected {
                surface_id: 1,
                id: 1,
                seq: 4
            }
        ),
        "unexpected error: {err:?}"
    );

    // Cycle via re-registering existing node 1 under its descendant 3
    let reregister_cycle = vec![
        make_register_node(1, 1, 1, Some(0)),
        make_register_node(2, 1, 2, Some(1)),
        make_register_node(3, 1, 3, Some(2)),
        make_register_node(4, 1, 1, Some(3)),
    ];
    let err = validate_trace_file(
        &build_v3_file(surfaces.clone(), reregister_cycle),
        ImportLimits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::CycleDetected {
                surface_id: 1,
                id: 1,
                seq: 4
            }
        ),
        "unexpected error: {err:?}"
    );

    // Subtree reparent pushing a descendant to depth 129 must fail at exact seq
    let mut events = Vec::new();
    let mut seq = 1u64;
    // Build chain 0 <- 1 <- ... <- 125 (depth of 125 is 126)
    for i in 1u32..=125 {
        events.push(make_register_node(seq, 1, i, Some(i - 1)));
        seq += 1;
    }
    // Build 3-node subtree under root: 0 <- 200 <- 201 <- 202
    events.push(make_register_node(seq, 1, 200, Some(0)));
    seq += 1;
    events.push(make_register_node(seq, 1, 201, Some(200)));
    seq += 1;
    events.push(make_register_node(seq, 1, 202, Some(201)));
    seq += 1;

    // Reparenting 200 under 124 (depth 125) puts 200@126, 201@127, 202@128 -> VALID
    let mut ok_events = events.clone();
    ok_events.push(EventV3 {
        base: make_base_event(seq, 1, 1),
        payload: EventPayloadV3::UpdateNode {
            node_id: 200,
            generation: 1,
            parent: Some(Some(124)),
            frame: None,
            style: None,
            text: None,
            scroll_content: None,
            modal: None,
            privacy: None,
            pointer_events: None,
        },
    });
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), ok_events),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_depth_seen, 128);

    // Reparenting 200 under 125 (depth 126) puts 202@129 -> TreeDepthExceeded
    events.push(EventV3 {
        base: make_base_event(seq, 1, 1),
        payload: EventPayloadV3::UpdateNode {
            node_id: 200,
            generation: 1,
            parent: Some(Some(125)),
            frame: None,
            style: None,
            text: None,
            scroll_content: None,
            modal: None,
            privacy: None,
            pointer_events: None,
        },
    });
    let err =
        validate_trace_file(&build_v3_file(surfaces, events), ImportLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::TreeDepthExceeded {
                depth: 129,
                limit: 128,
                seq: s
            } if s == seq
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_unregister_node_orphan_promotion_updates_depths_and_count() {
    let surfaces = make_single_surface();

    // 0 <- 1 <- 2 <- 3 (depths 1, 2, 3, 4)
    let mut events = vec![
        make_register_node(1, 1, 1, Some(0)),
        make_register_node(2, 1, 2, Some(1)),
        make_register_node(3, 1, 3, Some(2)),
        EventV3 {
            base: make_base_event(4, 1, 1),
            payload: EventPayloadV3::UnregisterNode {
                node_id: 1,
                generation: 1,
            },
        },
    ];
    // After unregistering 1, node 2 is promoted to depth 1 and node 3 to depth 2.
    // Attaching 126 more nodes (10..=135) under node 3 reaches depth 128 (valid!).
    let mut seq = 5u64;
    let mut prev = 3u32;
    for nid in 10u32..=135 {
        events.push(make_register_node(seq, 1, nid, Some(prev)));
        prev = nid;
        seq += 1;
    }
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), events.clone()),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_depth_seen, 128);
    assert_eq!(report.max_nodes_seen, 129); // root(0), 2, 3, and 126 nodes = 129 active

    // One more node pushes depth to 129 -> rejected at exact seq
    events.push(make_register_node(seq, 1, 136, Some(prev)));
    let err =
        validate_trace_file(&build_v3_file(surfaces, events), ImportLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::TreeDepthExceeded {
                depth: 129,
                limit: 128,
                seq: s
            } if s == seq
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_trace_batch_create_insert_remove_delete_and_cycle() {
    let surfaces = make_single_surface();

    // Valid create -> insert -> remove -> delete sequence
    let batch_ok = EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::TraceBatch {
            step_verb: "mount".to_string(),
            batch_ordinal: 1,
            ops: vec![
                OpV3::Create {
                    id: 1,
                    kind: ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: 1,
                    test_id_code: None,
                },
                OpV3::Create {
                    id: 2,
                    kind: ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: 1,
                    test_id_code: None,
                },
                OpV3::Create {
                    id: 3,
                    kind: ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: 1,
                    test_id_code: None,
                },
                OpV3::Insert {
                    parent: 0,
                    child: 1,
                    before: None,
                },
                OpV3::Insert {
                    parent: 1,
                    child: 2,
                    before: None,
                },
                OpV3::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                // Delete node 1 -> orphans 2 (depth 1) and 3 (depth 2)
                OpV3::Delete { id: 1 },
                // Remove node 3 -> detaches 3 (depth 1)
                OpV3::Remove { id: 3 },
            ],
            skipped: 0,
        },
    };
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), vec![batch_ok]),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_nodes_seen, 4);
    assert_eq!(report.max_depth_seen, 1);

    // Cycle inside TraceBatch must be caught at batch seq
    let batch_cycle = EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::TraceBatch {
            step_verb: "cycle".to_string(),
            batch_ordinal: 1,
            ops: vec![
                OpV3::Create {
                    id: 1,
                    kind: ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: 1,
                    test_id_code: None,
                },
                OpV3::Create {
                    id: 2,
                    kind: ViewKindTag::View,
                    privacy: PrivacyLevel::MaskText,
                    generation: 1,
                    test_id_code: None,
                },
                OpV3::Insert {
                    parent: 1,
                    child: 2,
                    before: None,
                },
                OpV3::Insert {
                    parent: 2,
                    child: 1,
                    before: None,
                },
            ],
            skipped: 0,
        },
    };
    let err = validate_trace_file(
        &build_v3_file(surfaces, vec![batch_cycle]),
        ImportLimits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::CycleDetected {
                surface_id: 1,
                seq: 1,
                ..
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_dangling_parent_materialization_revalidates_subtree() {
    let surfaces = make_single_surface();
    let dangling_batch = EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::TraceBatch {
            step_verb: "dangling".to_string(),
            batch_ordinal: 1,
            ops: vec![
                OpV3::Insert {
                    parent: 99,
                    child: 1,
                    before: None,
                },
                OpV3::Insert {
                    parent: 1,
                    child: 2,
                    before: None,
                },
            ],
            skipped: 0,
        },
    };

    // Before node 99 exists, the dangling chain 2 -> 1 -> 99(missing) has depth 3.
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), vec![dangling_batch.clone()]),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_depth_seen, 3);

    // Materializing missing node 99 under root must revalidate its pre-existing subtree:
    // root(0) <- 99 <- 1 <- 2 is depth 4, not the stale depth 3 left by the dangling walk.
    let materialized = vec![
        dangling_batch.clone(),
        make_register_node(2, 1, 99, Some(0)),
    ];
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), materialized.clone()),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_depth_seen, 4);

    // The same materialization must overflow when max_tree_depth = 3.
    let limits = ImportLimits {
        max_tree_depth: 3,
        ..ImportLimits::default()
    };
    let err =
        validate_trace_file(&build_v3_file(surfaces.clone(), materialized), limits).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::TreeDepthExceeded {
                depth: 4,
                limit: 3,
                seq: 2
            }
        ),
        "unexpected error: {err:?}"
    );

    // Registering the missing parent under its own descendant must be rejected as a cycle.
    let cyclic = vec![dangling_batch, make_register_node(2, 1, 99, Some(2))];
    let err =
        validate_trace_file(&build_v3_file(surfaces, cyclic), ImportLimits::default()).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::CycleDetected {
                surface_id: 1,
                id: 99,
                seq: 2
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_node_count_limit_is_global_for_update_batch_and_keyframe() {
    use crate::{MirrorNodeV3, SurfaceMirrorState};

    let surfaces = make_single_surface();
    let limits = ImportLimits {
        max_nodes: 3,
        ..ImportLimits::default()
    };

    let update_parent = |seq: u64, node_id: u32, parent: u32| EventV3 {
        base: make_base_event(seq, 1, 1),
        payload: EventPayloadV3::UpdateNode {
            node_id,
            generation: 1,
            parent: Some(Some(parent)),
            frame: None,
            style: None,
            text: None,
            scroll_content: None,
            modal: None,
            privacy: None,
            pointer_events: None,
        },
    };

    // update_node may materialize a previously unknown node; those inserts must count toward
    // the same global max_nodes budget as register_node.
    let update_events = vec![
        make_register_node(1, 1, 1, Some(0)),
        update_parent(2, 2, 1),
        update_parent(3, 3, 2),
    ];
    let err =
        validate_trace_file(&build_v3_file(surfaces.clone(), update_events), limits).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::NodeCountExceeded {
                actual: 4,
                limit: 3,
                seq: 3
            }
        ),
        "unexpected error: {err:?}"
    );

    // trace_batch insert can also materialize nodes without a create op; enforce the global
    // budget while the batch is applied rather than only checking per-surface create ops.
    let batch_events = vec![EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::TraceBatch {
            step_verb: "count".to_string(),
            batch_ordinal: 1,
            ops: vec![
                OpV3::Insert {
                    parent: 0,
                    child: 1,
                    before: None,
                },
                OpV3::Insert {
                    parent: 1,
                    child: 2,
                    before: None,
                },
                OpV3::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
            ],
            skipped: 0,
        },
    }];
    let err =
        validate_trace_file(&build_v3_file(surfaces.clone(), batch_events), limits).unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::NodeCountExceeded {
                actual: 4,
                limit: 3,
                seq: 1
            }
        ),
        "unexpected error: {err:?}"
    );

    // Keyframes replace one surface, but the budget remains global across all active surfaces.
    let make_node = |id: u32, parent: Option<u32>| MirrorNodeV3 {
        id,
        generation: 1,
        kind: ViewKindTag::View,
        privacy: PrivacyLevel::MaskText,
        role_code: None,
        test_id_code: None,
        parent,
        children: Vec::new(),
        frame: [0.0, 0.0, 10.0, 10.0],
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
        created_seq: 1,
        last_change_seq: 1,
    };
    let mut kf_nodes = BTreeMap::new();
    kf_nodes.insert(0, make_node(0, None));
    kf_nodes.insert(10, make_node(10, Some(0)));
    let keyframe = EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::Keyframe {
            state: Box::new(SurfaceMirrorState {
                surface_id: 1,
                window_instance: 1,
                space_id: 1,
                root: 0,
                epoch: 1,
                viewport: ViewportState::default(),
                nodes: kf_nodes,
                tree_order: vec![0, 10],
                native_snapshot: None,
                last_touch: None,
                next_gen: 2,
                corrupted: false,
            }),
            through_seq: 1,
            partial: false,
            missing_reasons: Vec::new(),
        },
    };

    let mut two_surfaces = make_single_surface();
    two_surfaces.insert(
        2,
        SurfaceDescriptor {
            surface_id: 2,
            window_instance: 2,
            space_id: 2,
            root: 0,
            kind: SurfaceKind::MainWindow,
            label_code: "secondary".to_string(),
            viewport: ViewportState::default(),
        },
    );
    let report = validate_trace_file(
        &build_v3_file(two_surfaces.clone(), vec![keyframe.clone()]),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_nodes_seen, 3);

    let tight_limits = ImportLimits {
        max_nodes: 2,
        ..ImportLimits::default()
    };
    let err = validate_trace_file(&build_v3_file(two_surfaces, vec![keyframe]), tight_limits)
        .unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::NodeCountExceeded {
                actual: 3,
                limit: 2,
                seq: 1
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_keyframe_reset_and_validation() {
    use crate::{MirrorNodeV3, SurfaceMirrorState};

    let surfaces = make_single_surface();

    let make_node = |id: u32, parent: Option<u32>| MirrorNodeV3 {
        id,
        generation: 1,
        kind: ViewKindTag::View,
        privacy: PrivacyLevel::MaskText,
        role_code: None,
        test_id_code: None,
        parent,
        children: Vec::new(),
        frame: [0.0, 0.0, 10.0, 10.0],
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
        created_seq: 1,
        last_change_seq: 1,
    };

    let mut kf_nodes = BTreeMap::new();
    kf_nodes.insert(0, make_node(0, None));
    kf_nodes.insert(10, make_node(10, Some(0)));
    kf_nodes.insert(11, make_node(11, Some(10)));
    kf_nodes.insert(12, make_node(12, Some(11)));
    kf_nodes.insert(13, make_node(13, Some(12)));

    let keyframe = EventV3 {
        base: make_base_event(2, 1, 1),
        payload: EventPayloadV3::Keyframe {
            state: Box::new(SurfaceMirrorState {
                surface_id: 1,
                window_instance: 1,
                space_id: 1,
                root: 0,
                epoch: 1,
                viewport: ViewportState::default(),
                nodes: kf_nodes,
                tree_order: vec![0, 10, 11, 12, 13],
                native_snapshot: None,
                last_touch: None,
                next_gen: 2,
                corrupted: false,
            }),
            through_seq: 2,
            partial: false,
            missing_reasons: Vec::new(),
        },
    };

    // Register node 1, then Keyframe replaces topology with 0<-10<-11<-12<-13 (depth 5),
    // then RegisterNode 14 under 13 -> depth 6!
    let events = vec![
        make_register_node(1, 1, 1, Some(0)),
        keyframe,
        make_register_node(3, 1, 14, Some(13)),
    ];
    let report = validate_trace_file(
        &build_v3_file(surfaces.clone(), events),
        ImportLimits::default(),
    )
    .unwrap();
    assert_eq!(report.max_nodes_seen, 6);
    assert_eq!(report.max_depth_seen, 6);

    // Keyframe with a cycle must be rejected at keyframe seq
    let mut bad_nodes = BTreeMap::new();
    bad_nodes.insert(1, make_node(1, Some(2)));
    bad_nodes.insert(2, make_node(2, Some(1)));
    let bad_kf = EventV3 {
        base: make_base_event(1, 1, 1),
        payload: EventPayloadV3::Keyframe {
            state: Box::new(SurfaceMirrorState {
                surface_id: 1,
                window_instance: 1,
                space_id: 1,
                root: 0,
                epoch: 1,
                viewport: ViewportState::default(),
                nodes: bad_nodes,
                tree_order: vec![1, 2],
                native_snapshot: None,
                last_touch: None,
                next_gen: 2,
                corrupted: false,
            }),
            through_seq: 1,
            partial: false,
            missing_reasons: Vec::new(),
        },
    };
    let err = validate_trace_file(
        &build_v3_file(surfaces, vec![bad_kf]),
        ImportLimits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            ValidationError::CycleDetected {
                surface_id: 1,
                seq: 1,
                ..
            }
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn topology_3000_register_nodes_completes_within_linear_budget() {
    let surfaces = make_single_surface();
    let n = 3_000u32;
    let depth_cap = 64u32;
    let events: Vec<EventV3> = (1..=n)
        .map(|i| {
            let parent = if i == 1 || i % depth_cap == 1 {
                0
            } else {
                i - 1
            };
            make_register_node(u64::from(i), 1, i, Some(parent))
        })
        .collect();
    let trace = build_v3_file(surfaces, events);

    let start = std::time::Instant::now();
    let report = validate_trace_file(&trace, ImportLimits::default()).unwrap();
    let elapsed = start.elapsed();

    assert_eq!(report.max_nodes_seen, 3_001);
    assert_eq!(report.max_depth_seen, 65);
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "3,000 RegisterNode validation exceeded linear budget: {elapsed:?}"
    );
}

/// Brute-force reference oracle matching the original full-surface ancestor walk.
fn oracle_effective_privacy(
    nodes: &BTreeMap<u32, (Option<u32>, PrivacyLevel)>,
    id: u32,
) -> PrivacyLevel {
    let mut effective = PrivacyLevel::SafeStatic;
    let mut cur = Some(id);
    let mut visited = BTreeSet::new();
    while let Some(nid) = cur {
        if !visited.insert(nid) {
            break;
        }
        if let Some(&(parent, own)) = nodes.get(&nid) {
            effective = PrivacyLevel::inherit(effective, own);
            cur = parent;
        } else {
            break;
        }
    }
    effective
}

#[test]
fn spatial_privacy_index_out_of_order_reparent_upgrade_downgrade_and_remove() {
    let mut spi = SpatialPrivacyIndex::new();

    // 1. Out-of-order registration: grandchild (3) -> child (2) -> parent (1).
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            3,
            Some(2),
            PrivacyLevel::SafeStatic,
            [4.0, 4.0, 20.0, 20.0]
        ),
        PrivacyLevel::SafeStatic
    );
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            2,
            Some(1),
            PrivacyLevel::SafeStatic,
            [10.0, 10.0, 60.0, 40.0]
        ),
        PrivacyLevel::SafeStatic
    );
    assert!(!spi.is_masked_subtree_interior(1, 1, 2));
    assert!(!spi.is_masked_subtree_interior(1, 1, 3));

    // Register parent (1) as MaskSubtree -> propagates to 2 and 3.
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            1,
            None,
            PrivacyLevel::MaskSubtree,
            [100.0, 100.0, 200.0, 120.0]
        ),
        PrivacyLevel::MaskSubtree
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::MaskSubtree);
    assert!(!spi.is_masked_subtree_interior(1, 1, 1));
    assert!(spi.is_masked_subtree_interior(1, 1, 2));
    assert!(spi.is_masked_subtree_interior(1, 1, 3));
    assert_eq!(
        spi.find_mask_subtree_hit(1, 1, 115.0, 115.0, Some(3)),
        Some((1, [100.0, 100.0, 200.0, 120.0]))
    );

    // 2. Reparent subtree (2 -> 3) to a SafeStatic root (10) -> downgrades 2 and 3.
    spi.upsert_node(
        1,
        1,
        10,
        None,
        PrivacyLevel::SafeStatic,
        [0.0, 0.0, 400.0, 400.0],
    );
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            2,
            Some(10),
            PrivacyLevel::SafeStatic,
            [10.0, 10.0, 60.0, 40.0]
        ),
        PrivacyLevel::SafeStatic
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::SafeStatic);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::SafeStatic);
    assert!(!spi.is_masked_subtree_interior(1, 1, 2));
    assert!(!spi.is_masked_subtree_interior(1, 1, 3));

    // 3. Upgrade existing container (10) to MaskSubtree -> propagates to 2 and 3.
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            10,
            None,
            PrivacyLevel::MaskSubtree,
            [0.0, 0.0, 400.0, 400.0]
        ),
        PrivacyLevel::MaskSubtree
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::MaskSubtree);

    // Add shielded inner MaskSubtree branch: 10 -> 20 (MaskSubtree) -> 21 (SafeStatic).
    spi.upsert_node(
        1,
        1,
        20,
        Some(10),
        PrivacyLevel::MaskSubtree,
        [10.0, 10.0, 50.0, 50.0],
    );
    spi.upsert_node(
        1,
        1,
        21,
        Some(20),
        PrivacyLevel::SafeStatic,
        [2.0, 2.0, 10.0, 10.0],
    );

    // 4. Downgrade root (10) to MaskText -> 2 & 3 downgrade to MaskText, while 20 & 21 stay MaskSubtree!
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            10,
            None,
            PrivacyLevel::MaskText,
            [0.0, 0.0, 400.0, 400.0]
        ),
        PrivacyLevel::MaskText
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::MaskText);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::MaskText);
    assert_eq!(spi.effective_privacy(1, 1, 20), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 21), PrivacyLevel::MaskSubtree);
    assert!(!spi.is_masked_subtree_interior(1, 1, 20));
    assert!(spi.is_masked_subtree_interior(1, 1, 21));

    // 5. Remove MaskSubtree parent (20) -> orphaned child (21) immediately downgrades to SafeStatic.
    spi.remove_node(1, 1, 20);
    assert_eq!(spi.effective_privacy(1, 1, 21), PrivacyLevel::SafeStatic);
    assert!(!spi.is_masked_subtree_interior(1, 1, 21));

    // Re-inserting parent (20) as MaskSubtree re-propagates to orphaned child (21).
    spi.upsert_node(
        1,
        1,
        20,
        Some(10),
        PrivacyLevel::MaskSubtree,
        [10.0, 10.0, 50.0, 50.0],
    );
    assert_eq!(spi.effective_privacy(1, 1, 21), PrivacyLevel::MaskSubtree);
    assert!(spi.is_masked_subtree_interior(1, 1, 21));

    // 6. Clear operations reset surface/epoch state cleanly.
    spi.upsert_node(
        2,
        1,
        99,
        None,
        PrivacyLevel::MaskSubtree,
        [0.0, 0.0, 50.0, 50.0],
    );
    spi.clear_surface_epoch(1, 1);
    assert_eq!(spi.effective_privacy(1, 1, 20), PrivacyLevel::MaskText); // missing -> default
    assert_eq!(spi.effective_privacy(2, 1, 99), PrivacyLevel::MaskSubtree);
    spi.clear_surface(2);
    assert_eq!(spi.effective_privacy(2, 1, 99), PrivacyLevel::MaskText);
}

#[test]
fn spatial_privacy_index_cycle_safety_and_oracle_parity() {
    let mut spi = SpatialPrivacyIndex::new();

    // Self-loop upgrade & downgrade: 1 -> 1.
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            1,
            Some(1),
            PrivacyLevel::MaskSubtree,
            [0.0, 0.0, 10.0, 10.0]
        ),
        PrivacyLevel::MaskSubtree
    );
    assert_eq!(
        spi.upsert_node(
            1,
            1,
            1,
            Some(1),
            PrivacyLevel::SafeStatic,
            [0.0, 0.0, 10.0, 10.0]
        ),
        PrivacyLevel::SafeStatic
    );
    spi.remove_node(1, 1, 1);

    // 3-cycle with hanging tail: 4 -> 1 -> 2 -> 3 -> 1.
    spi.upsert_node(1, 1, 1, Some(2), PrivacyLevel::SafeStatic, [0.0; 4]);
    spi.upsert_node(1, 1, 2, Some(3), PrivacyLevel::MaskText, [0.0; 4]);
    spi.upsert_node(1, 1, 3, Some(1), PrivacyLevel::SafeStatic, [0.0; 4]);
    spi.upsert_node(1, 1, 4, Some(1), PrivacyLevel::SafeStatic, [0.0; 4]);
    for nid in [1, 2, 3, 4] {
        assert_eq!(spi.effective_privacy(1, 1, nid), PrivacyLevel::MaskText);
    }

    // Upgrade node 3 in cycle to MaskSubtree -> all 4 nodes become MaskSubtree.
    spi.upsert_node(1, 1, 3, Some(1), PrivacyLevel::MaskSubtree, [0.0; 4]);
    for nid in [1, 2, 3, 4] {
        assert_eq!(spi.effective_privacy(1, 1, nid), PrivacyLevel::MaskSubtree);
    }

    // Downgrade node 3 back to SafeStatic -> all 4 nodes drop back to MaskText (from node 2).
    spi.upsert_node(1, 1, 3, Some(1), PrivacyLevel::SafeStatic, [0.0; 4]);
    for nid in [1, 2, 3, 4] {
        assert_eq!(spi.effective_privacy(1, 1, nid), PrivacyLevel::MaskText);
    }

    // Batch reindex on the exact same cyclic graph must produce identical results.
    spi.reindex_surface_epoch(
        1,
        2,
        [
            BatchPrivacyNode {
                node_id: 1,
                parent: Some(2),
                own_privacy: PrivacyLevel::SafeStatic,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
            },
            BatchPrivacyNode {
                node_id: 2,
                parent: Some(3),
                own_privacy: PrivacyLevel::MaskText,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
            },
            BatchPrivacyNode {
                node_id: 3,
                parent: Some(1),
                own_privacy: PrivacyLevel::SafeStatic,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
            },
            BatchPrivacyNode {
                node_id: 4,
                parent: Some(1),
                own_privacy: PrivacyLevel::SafeStatic,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
            },
        ],
    );
    for nid in [1, 2, 3, 4] {
        assert_eq!(spi.effective_privacy(1, 2, nid), PrivacyLevel::MaskText);
    }

    // Deterministic pseudo-random differential test against reference oracle (trees + cycles).
    let mut rng_state: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_u32 = || -> u32 {
        rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (rng_state >> 32) as u32
    };

    let mut spi_diff = SpatialPrivacyIndex::new();
    let mut oracle: BTreeMap<u32, (Option<u32>, PrivacyLevel)> = BTreeMap::new();
    let levels = [
        PrivacyLevel::SafeStatic,
        PrivacyLevel::MaskText,
        PrivacyLevel::MaskSubtree,
    ];

    for step in 0..500u32 {
        let op = next_u32() % 10;
        let nid = (next_u32() % 16) + 1;
        if op < 7 {
            let parent = if next_u32() % 5 == 0 {
                None
            } else {
                Some((next_u32() % 16) + 1)
            };
            let own = levels[(next_u32() % 3) as usize];
            spi_diff.upsert_node(1, 1, nid, parent, own, [0.0, 0.0, 10.0, 10.0]);
            oracle.insert(nid, (parent, own));
        } else if op < 9 {
            spi_diff.remove_node(1, 1, nid);
            oracle.remove(&nid);
        } else {
            spi_diff.reindex_surface_epoch(
                1,
                1,
                oracle
                    .iter()
                    .map(|(&id, &(parent, own_privacy))| BatchPrivacyNode {
                        node_id: id,
                        parent,
                        own_privacy,
                        frame: [0.0, 0.0, 10.0, 10.0],
                        scroll_offset: [0.0, 0.0],
                    }),
            );
        }

        for &id in oracle.keys() {
            let expected = oracle_effective_privacy(&oracle, id);
            let actual = spi_diff.effective_privacy(1, 1, id);
            assert_eq!(
                actual, expected,
                "oracle mismatch at step {step} for node {id}: expected {expected:?}, got {actual:?}"
            );
        }
    }
}

#[test]
fn spatial_privacy_index_linear_work_budget_regression_2000_nodes() {
    const NODE_COUNT: u32 = 2_000;
    const DEPTH: u32 = 32;

    let mut spi = SpatialPrivacyIndex::new();
    spi.reset_propagation_steps();

    // Top-down mount of 2,000 nodes (depth 32) must perform strictly linear (zero propagation) work.
    // Restoring full-surface propagation would perform ~2,001,000 node visits and immediately fail.
    for i in 0..NODE_COUNT {
        let parent = if i == 0 {
            None
        } else if (i - 1) % DEPTH == 0 {
            Some(0)
        } else {
            Some(i - 1)
        };
        let own = if i == 257 {
            PrivacyLevel::MaskSubtree
        } else {
            PrivacyLevel::SafeStatic
        };
        spi.upsert_node(1, 1, i, parent, own, [0.0, i as f32, 100.0, 20.0]);
    }

    let mount_steps = spi.propagation_steps();
    assert!(
        mount_steps <= NODE_COUNT as usize,
        "top-down mount of {NODE_COUNT} nodes exceeded linear work budget: {mount_steps} steps"
    );
    assert_eq!(
        mount_steps, 0,
        "top-down mount should perform zero descendant propagation steps, got {mount_steps}"
    );
    // Spot-check inherited MaskSubtree inside the depth-32 branch starting at node 257 (257 -> 258 -> ... -> 288).
    assert_eq!(spi.effective_privacy(1, 1, 257), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 258), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 288), PrivacyLevel::MaskSubtree);
    assert!(spi.is_masked_subtree_interior(1, 1, 258));
    assert_eq!(spi.effective_privacy(1, 1, 1), PrivacyLevel::SafeStatic);

    // Batch reindex of the same 2,000 nodes (in reverse / out-of-order sequence) must visit each node once.
    spi.reset_propagation_steps();
    spi.reindex_surface_epoch(
        1,
        2,
        (0..NODE_COUNT).rev().map(|i| {
            let parent = if i == 0 {
                None
            } else if (i - 1) % DEPTH == 0 {
                Some(0)
            } else {
                Some(i - 1)
            };
            let own = if i == 257 {
                PrivacyLevel::MaskSubtree
            } else {
                PrivacyLevel::SafeStatic
            };
            BatchPrivacyNode {
                node_id: i,
                parent,
                own_privacy: own,
                frame: [0.0, i as f32, 100.0, 20.0],
                scroll_offset: [0.0, 0.0],
            }
        }),
    );

    let reindex_steps = spi.propagation_steps();
    assert_eq!(
        reindex_steps, NODE_COUNT as usize,
        "batch reindex of {NODE_COUNT} acyclic nodes must visit each node exactly once, got {reindex_steps}"
    );
    assert_eq!(spi.effective_privacy(1, 2, 257), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 2, 258), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 2, 288), PrivacyLevel::MaskSubtree);
    assert!(spi.is_masked_subtree_interior(1, 2, 258));
    assert_eq!(spi.effective_privacy(1, 2, 1), PrivacyLevel::SafeStatic);
}
