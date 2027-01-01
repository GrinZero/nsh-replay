use std::collections::{BTreeMap, BTreeSet};

use crate::{
    BaseEventV3, BatchPrivacyNode, CoverageReport, DEFAULT_ZSTD_LEVEL, EventPayloadV3,
    EventSource, EventV3, EvidenceLevel, Fnv1a64Writer, GapCode, ImportLimits, Insets,
    IntegrityReport, IntegrityStatus, MultiSurfaceMirrorReducer, NodeStyle, OpV3, PROTOCOL_MAJOR,
    PROTOCOL_MINOR, PROTOCOL_VERSION, PointerEventsMode, PrivacyLevel, PrivacyPolicy,
    RedactedTextPayload, SpatialPrivacyIndex, SurfaceDescriptor, SurfaceKind, TimeKind, TimeRange,
    TraceFileV3, TraceImportOptions, ValidationError, ViewKindTag, ViewportState,
    decode_any_trace_bytes, decode_nshrec_zst, default_mark_dictionary, default_role_dictionary,
    default_test_id_dictionary, encode_nshrec_zst, format_checksum, import_nsh_test_trace,
    validate_trace_file,
};

fn build_v3_file(
    surfaces: BTreeMap<u32, SurfaceDescriptor>,
    events: Vec<EventV3>,
) -> TraceFileV3 {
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
    assert!(!called, "raw_len_fn must never be invoked for secure inputs");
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
    assert!(!json.contains("stateBucket"), "stateBucket must be omitted: {json}");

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
    assert!(matches!(err, ValidationError::SensitiveInputLengthLeak { .. }));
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
    assert_eq!(reducer.surface(1).unwrap().nodes[&4].frame, [10.0, 20.0, 80.0, 36.0]);
    assert_eq!(reducer.surface(2).unwrap().nodes[&4].frame, [0.0, 0.0, 300.0, 140.0]);
    assert_eq!(reducer.surface(1).unwrap().nodes[&4].privacy, PrivacyLevel::SafeStatic);
    assert_eq!(reducer.surface(2).unwrap().nodes[&4].privacy, PrivacyLevel::MaskSubtree);

    // Spatial privacy index must also isolate surfaces: tapping (50, 50) on surface 1 is NOT masked,
    // while tapping (50, 50) on surface 2 IS masked by surface 2's vault node #4!
    let mut spi = SpatialPrivacyIndex::new();
    spi.upsert_node(1, 1, 4, Some(0), PrivacyLevel::SafeStatic, [10.0, 20.0, 80.0, 36.0]);
    spi.upsert_node(2, 1, 4, Some(0), PrivacyLevel::MaskSubtree, [0.0, 0.0, 300.0, 140.0]);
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
    assert!(matches!(err, ValidationError::InvalidParentReference { .. }));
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
        let (v3, header, report) =
            decode_any_trace_bytes(&bytes, ImportLimits::default()).unwrap();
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
        spi.upsert_node(1, 1, 3, Some(2), PrivacyLevel::SafeStatic, [4.0, 4.0, 20.0, 20.0]),
        PrivacyLevel::SafeStatic
    );
    assert_eq!(
        spi.upsert_node(1, 1, 2, Some(1), PrivacyLevel::SafeStatic, [10.0, 10.0, 60.0, 40.0]),
        PrivacyLevel::SafeStatic
    );
    assert!(!spi.is_masked_subtree_interior(1, 1, 2));
    assert!(!spi.is_masked_subtree_interior(1, 1, 3));

    // Register parent (1) as MaskSubtree -> propagates to 2 and 3.
    assert_eq!(
        spi.upsert_node(1, 1, 1, None, PrivacyLevel::MaskSubtree, [100.0, 100.0, 200.0, 120.0]),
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
    spi.upsert_node(1, 1, 10, None, PrivacyLevel::SafeStatic, [0.0, 0.0, 400.0, 400.0]);
    assert_eq!(
        spi.upsert_node(1, 1, 2, Some(10), PrivacyLevel::SafeStatic, [10.0, 10.0, 60.0, 40.0]),
        PrivacyLevel::SafeStatic
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::SafeStatic);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::SafeStatic);
    assert!(!spi.is_masked_subtree_interior(1, 1, 2));
    assert!(!spi.is_masked_subtree_interior(1, 1, 3));

    // 3. Upgrade existing container (10) to MaskSubtree -> propagates to 2 and 3.
    assert_eq!(
        spi.upsert_node(1, 1, 10, None, PrivacyLevel::MaskSubtree, [0.0, 0.0, 400.0, 400.0]),
        PrivacyLevel::MaskSubtree
    );
    assert_eq!(spi.effective_privacy(1, 1, 2), PrivacyLevel::MaskSubtree);
    assert_eq!(spi.effective_privacy(1, 1, 3), PrivacyLevel::MaskSubtree);

    // Add shielded inner MaskSubtree branch: 10 -> 20 (MaskSubtree) -> 21 (SafeStatic).
    spi.upsert_node(1, 1, 20, Some(10), PrivacyLevel::MaskSubtree, [10.0, 10.0, 50.0, 50.0]);
    spi.upsert_node(1, 1, 21, Some(20), PrivacyLevel::SafeStatic, [2.0, 2.0, 10.0, 10.0]);

    // 4. Downgrade root (10) to MaskText -> 2 & 3 downgrade to MaskText, while 20 & 21 stay MaskSubtree!
    assert_eq!(
        spi.upsert_node(1, 1, 10, None, PrivacyLevel::MaskText, [0.0, 0.0, 400.0, 400.0]),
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
    spi.upsert_node(1, 1, 20, Some(10), PrivacyLevel::MaskSubtree, [10.0, 10.0, 50.0, 50.0]);
    assert_eq!(spi.effective_privacy(1, 1, 21), PrivacyLevel::MaskSubtree);
    assert!(spi.is_masked_subtree_interior(1, 1, 21));

    // 6. Clear operations reset surface/epoch state cleanly.
    spi.upsert_node(2, 1, 99, None, PrivacyLevel::MaskSubtree, [0.0, 0.0, 50.0, 50.0]);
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
        spi.upsert_node(1, 1, 1, Some(1), PrivacyLevel::MaskSubtree, [0.0, 0.0, 10.0, 10.0]),
        PrivacyLevel::MaskSubtree
    );
    assert_eq!(
        spi.upsert_node(1, 1, 1, Some(1), PrivacyLevel::SafeStatic, [0.0, 0.0, 10.0, 10.0]),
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
                oracle.iter().map(|(&id, &(parent, own_privacy))| BatchPrivacyNode {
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
