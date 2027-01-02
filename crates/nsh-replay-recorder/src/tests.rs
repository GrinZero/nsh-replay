use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nsh_replay_protocol::{
    ActivationAction, EventPayloadV3, ImportLimits, Insets, NodeRefId, NodeStyle,
    PointerEventsMode, PointerPhase, PrivacyLevel, PrivacyPolicy, SurfaceDescriptor, SurfaceKind,
    TargetResolution, TouchPhase, ViewKindTag, ViewportState, validate_trace_file,
};

use crate::probe::{
    NoopPlatformProbe, PlatformProbe, ProbeBudget, ProbeCapabilities, ProbeDriver, ProbeError,
    ProbeNode, ProbeRequest, SurfaceSnapshot, ios, macos, windows,
};
use crate::{ManualClock, NodeRegistration, RecorderConfig, SessionRecorderV3, StandbyMode};

fn simple_node(
    surface_id: u32,
    node_id: u32,
    parent: Option<u32>,
    kind: ViewKindTag,
    frame: [f32; 4],
    raw_test_id: Option<&str>,
    raw_text: Option<&str>,
) -> NodeRegistration {
    NodeRegistration {
        surface_id,
        node_id,
        generation: 1,
        parent,
        view_kind: kind,
        role_code: None,
        raw_test_id: raw_test_id.map(String::from),
        own_privacy: None,
        frame,
        style: NodeStyle::default(),
        raw_text: raw_text.map(String::from),
        text_style: None,
        scroll_content: None,
        modal: None,
        placeholder: None,
        pointer_events: PointerEventsMode::Auto,
    }
}

#[test]
fn password_input_differential_test_produces_byte_identical_v3_traces() {
    let run_with_password = |password: &str| {
        let clock = Arc::new(ManualClock::new(1_000));
        let policy = PrivacyPolicy {
            allow_non_sensitive_input_len: true, // Even with non-sensitive len enabled!
            ..PrivacyPolicy::default()
        };
        let cfg = RecorderConfig {
            session_id: "sess_pwd_diff".to_string(),
            privacy_policy: policy,
            ..Default::default()
        };
        let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());

        // Password box OUTSIDE MaskSubtree (regular SafeStatic/MaskText parent)!
        rec.register_node(simple_node(
            1,
            10,
            Some(0),
            ViewKindTag::Input,
            [16.0, 200.0, 358.0, 44.0],
            Some("chat-input"),
            None,
        ));

        // Simulate user typing every single character of the password with varying cadence.
        for i in 1..=password.len() {
            clock.advance_ms(40);
            rec.record_input_state(1, 10, 1, true, true, false, None, || Some(i as u32));
        }

        // Also test IME composing suppression on non-secure field
        clock.advance_ms(50);
        rec.record_input_state(1, 10, 1, false, false, true, None, || Some(99));

        let trace = rec.finish().unwrap();
        validate_trace_file(&trace, ImportLimits::default()).unwrap();
        serde_json::to_vec(&trace).unwrap()
    };

    let bytes_1 = run_with_password("x");
    let bytes_8 = run_with_password("Pa55w0rd");
    let bytes_24 = run_with_password("SuperSecretPassword_9021");
    let bytes_64 =
        run_with_password("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");

    assert_eq!(
        bytes_1, bytes_8,
        "1-char vs 8-char password trace diverged!"
    );
    assert_eq!(
        bytes_8, bytes_24,
        "8-char vs 24-char password trace diverged!"
    );
    assert_eq!(
        bytes_24, bytes_64,
        "24-char vs 64-char password trace diverged!"
    );

    let text = String::from_utf8(bytes_64).unwrap();
    assert!(
        !text.contains("charLen"),
        "charLen leaked in serialized trace: {text}"
    );
}

#[test]
fn dynamic_start_stop_emits_initial_keyframe_with_incremented_epoch() {
    let clock = Arc::new(ManualClock::new(0));
    let cfg = RecorderConfig {
        start_active: false, // Start OFF!
        standby_mode: StandbyMode::RegistryReady,
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());
    assert!(!rec.is_active());

    // Mount nodes while recording is OFF -> zero events queued, but standby registry tracks layout.
    rec.register_node(simple_node(
        1,
        10,
        Some(0),
        ViewKindTag::Button,
        [280.0, 740.0, 90.0, 40.0],
        Some("send-btn"),
        Some("Send"),
    ));
    rec.record_touch(
        1,
        TouchPhase::Start,
        1,
        300.0,
        750.0,
        None,
        Some(NodeRefId {
            node_id: 10,
            generation: 1,
        }),
        TargetResolution::NodeRefExact,
    );
    let snap_off = rec.snapshot().unwrap();
    assert_eq!(
        snap_off.events.len(),
        0,
        "disabled recorder must emit zero events"
    );

    // Turn ON mid-session -> epoch increments and immediate Keyframe captures node #10!
    clock.advance_ms(500);
    let ep = rec.start_capture();
    assert_eq!(ep, 2);
    assert!(rec.is_active());

    clock.advance_ms(50);
    rec.record_activation(
        1,
        NodeRefId {
            node_id: 10,
            generation: 1,
        },
        Some(NodeRefId {
            node_id: 10,
            generation: 1,
        }),
        ActivationAction::Press,
        None,
    );

    // Stop and restart again -> epoch 3!
    rec.stop_capture();
    clock.advance_ms(200);
    let ep3 = rec.start_capture();
    assert_eq!(ep3, 3);

    let trace = rec.finish().unwrap();
    validate_trace_file(&trace, ImportLimits::default()).unwrap();

    let kf_ep2 = trace
        .events
        .iter()
        .find(|e| e.base.epoch == 2 && matches!(e.payload, EventPayloadV3::Keyframe { .. }));
    assert!(
        kf_ep2.is_some(),
        "runtime start must synthesize initial Keyframe"
    );
    if let EventPayloadV3::Keyframe { state, .. } = &kf_ep2.unwrap().payload {
        assert!(
            state.nodes.contains_key(&10),
            "initial Keyframe must contain pre-mounted node #10"
        );
    }
}

#[test]
fn unified_spatial_privacy_index_isolates_surfaces_and_strips_masked_subtree() {
    let clock = Arc::new(ManualClock::new(0));
    let cfg = RecorderConfig {
        initial_surfaces: vec![
            SurfaceDescriptor {
                surface_id: 1,
                window_instance: 1,
                space_id: 1,
                root: 0,
                kind: SurfaceKind::MainWindow,
                label_code: "main".to_string(),
                viewport: ViewportState::default(),
            },
            SurfaceDescriptor {
                surface_id: 2,
                window_instance: 2,
                space_id: 2,
                root: 0,
                kind: SurfaceKind::FloatingPanel,
                label_code: "floating".to_string(),
                viewport: ViewportState {
                    w: 320.0,
                    h: 260.0,
                    insets: Insets::default(),
                    scale_factor: 2.0,
                },
            },
        ],
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());

    // Surface 1 has MaskSubtree vault #40 with inner secret child #41.
    let mut vault = simple_node(
        1,
        40,
        Some(0),
        ViewKindTag::View,
        [20.0, 100.0, 350.0, 120.0],
        Some("nsh-replay:mask-subtree"),
        None,
    );
    vault.own_privacy = Some(PrivacyLevel::MaskSubtree);
    rec.register_node(vault);

    // Interior child #41 must be stripped completely before enqueue!
    rec.register_node(simple_node(
        1,
        41,
        Some(40),
        ViewKindTag::Text,
        [10.0, 10.0, 200.0, 20.0],
        None,
        Some("CANARY_SECRET_VAULT_999"),
    ));

    // Continuous pointer move inside vault #40 must be dropped completely.
    let kept_move = rec.record_pointer(
        1,
        PointerPhase::Move,
        118.4,
        152.7,
        Some(NodeRefId {
            node_id: 41,
            generation: 1,
        }),
    );
    assert!(
        !kept_move,
        "continuous pointer inside MaskSubtree must be dropped"
    );

    // Discrete touch inside vault #40 snaps to container center (195, 160) & target #40.
    rec.record_touch(
        1,
        TouchPhase::Start,
        1,
        118.4,
        152.7,
        Some([98.4, 52.7]),
        Some(NodeRefId {
            node_id: 41,
            generation: 1,
        }),
        TargetResolution::NodeRefExact,
    );

    // Same coordinates on Surface 2 are NOT masked because Surface 2 has no MaskSubtree there!
    rec.record_touch(
        2,
        TouchPhase::Start,
        1,
        118.4,
        152.7,
        Some([18.4, 12.7]),
        None,
        TargetResolution::Unknown,
    );

    let trace = rec.finish().unwrap();
    validate_trace_file(&trace, ImportLimits::default()).unwrap();

    let json = serde_json::to_string(&trace).unwrap();
    assert!(!json.contains("CANARY_SECRET_VAULT_999"));
    assert!(!json.contains("118.4") || json.contains("\"surfaceId\":2"));

    let s1_touch = trace
        .events
        .iter()
        .find(|e| e.base.surface_id == 1 && matches!(e.payload, EventPayloadV3::Touch { .. }));
    if let EventPayloadV3::Touch {
        x,
        y,
        target,
        masked,
        local,
        ..
    } = &s1_touch.unwrap().payload
    {
        assert!(*masked);
        assert_eq!((*x, *y), (195.0, 160.0));
        assert_eq!(target.unwrap().node_id, 40);
        assert!(local.is_none());
    }

    let s2_touch = trace
        .events
        .iter()
        .find(|e| e.base.surface_id == 2 && matches!(e.payload, EventPayloadV3::Touch { .. }));
    if let EventPayloadV3::Touch { masked, x, .. } = &s2_touch.unwrap().payload {
        assert!(!*masked);
        assert!((*x - 118.4).abs() < 0.01);
    }
}

struct MockProbe {
    calls: AtomicUsize,
}

impl PlatformProbe for MockProbe {
    fn platform_name(&self) -> &'static str {
        "mock-probe"
    }

    fn capabilities(&self) -> ProbeCapabilities {
        ProbeCapabilities {
            read_only_tree: true,
            hit_test: true,
            insets: true,
            scroll_state: false,
            runs_on_main_thread: false,
            background_mta_only: true,
        }
    }

    fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(SurfaceSnapshot {
            surface_id: req.surface_id,
            epoch: req.epoch,
            viewport: ViewportState::default(),
            nodes: vec![
                ProbeNode {
                    native_local_id: 1,
                    parent_native_id: None,
                    linked_node_id: Some(0),
                    kind: ViewKindTag::Root,
                    raw_identifier: Some("nsh-surface:1".to_string()),
                    is_secure_input: false,
                    frame: [0.0, 0.0, 390.0, 844.0],
                    hidden: false,
                    alpha: 1.0,
                    clips_to_bounds: true,
                    z_order: 0,
                },
                ProbeNode {
                    native_local_id: 2,
                    parent_native_id: Some(1),
                    linked_node_id: Some(15),
                    kind: ViewKindTag::Input,
                    raw_identifier: Some("password-input".to_string()),
                    is_secure_input: true,
                    frame: [16.0, 200.0, 358.0, 44.0],
                    hidden: false,
                    alpha: 1.0,
                    clips_to_bounds: true,
                    z_order: 1,
                },
                ProbeNode {
                    native_local_id: 3,
                    parent_native_id: Some(2),
                    linked_node_id: None,
                    kind: ViewKindTag::Text,
                    raw_identifier: Some("dynamic-secret-child".to_string()),
                    is_secure_input: false,
                    frame: [20.0, 205.0, 200.0, 20.0],
                    hidden: false,
                    alpha: 1.0,
                    clips_to_bounds: false,
                    z_order: 2,
                },
            ],
            partial: false,
            partial_reason: None,
            elapsed_us: 120,
        })
    }
}

#[test]
fn probe_driver_enforces_epoch_check_and_redacts_secure_children() {
    let noop = NoopPlatformProbe;
    assert_eq!(noop.platform_name(), "noop");
    assert_eq!(
        noop.request_snapshot(ProbeRequest::for_surface(1, 1, ProbeBudget::default()))
            .unwrap_err(),
        ProbeError::Unsupported
    );

    let mock = Arc::new(MockProbe {
        calls: AtomicUsize::new(0),
    });
    let driver = ProbeDriver::new(mock, PrivacyPolicy::default());

    // Matching epoch succeeds and strips child #3 inside secure input #2!
    let (_vp, nodes, partial, _) = driver
        .capture_redacted_sync(
            ProbeRequest::for_surface(1, 2, ProbeBudget::default()),
            || 2,
        )
        .unwrap();
    assert!(!partial);
    assert_eq!(
        nodes.len(),
        2,
        "child #3 inside secure input #2 must be stripped"
    );
    assert_eq!(nodes[1].privacy, PrivacyLevel::MaskSubtree);
    assert_eq!(nodes[1].test_id_code.as_deref(), Some("password-input"));

    // Stale epoch is rejected cleanly!
    let err = driver
        .capture_redacted_sync(
            ProbeRequest::for_surface(1, 2, ProbeBudget::default()),
            || 3,
        )
        .unwrap_err();
    assert_eq!(
        err,
        ProbeError::StaleEpoch {
            expected: 3,
            actual: 2
        }
    );
}

#[test]
fn cross_platform_probe_coordinate_helpers_are_exact() {
    // macOS bottom-left -> top-left flip
    assert_eq!(
        macos::flip_macos_rect_to_top_left([10.0, 20.0, 100.0, 40.0], 600.0, false),
        [10.0, 540.0, 100.0, 40.0]
    );
    assert_eq!(macos::parse_macos_surface_root_id("nsh-surface:7"), Some(7));

    // iOS UIKit keyboard pan origin alignment & effective bottom inset
    assert_eq!(
        ios::align_uikit_rect_to_surface_root([16.0, 500.0, 358.0, 44.0], [0.0, 120.0]),
        [16.0, 380.0, 358.0, 44.0]
    );
    assert_eq!(ios::uikit_effective_bottom_inset(34.0, 302.0), 302.0);
    let diag = ios::diagnose_uikit_scroll_occlusion(
        844.0,
        Insets {
            safe_area: [47.0, 0.0, 34.0, 0.0],
            keyboard: [0.0, 0.0, 302.0, 0.0],
        },
        100.0,
        400.0,
        800.0,
        610.0,
    );
    assert_eq!(diag.scroll_gap_pt, 300.0);
    assert!(diag.occluded_by_bottom_inset);

    // Windows mixed-DPI physical pixels -> logical Points
    assert_eq!(
        windows::physical_px_rect_to_logical_points(
            [250.0, 300.0, 550.0, 450.0],
            [100.0, 150.0],
            1.5
        ),
        [100.0, 100.0, 200.0, 100.0]
    );
    assert_eq!(
        windows::parse_uia_surface_automation_id("nsh-surface:2"),
        Some(2)
    );
}

#[test]
fn start_capture_batch_reindex_preserves_privacy_and_register_node_redacts_consistently() {
    let clock = Arc::new(ManualClock::new(100));
    let cfg = RecorderConfig {
        start_active: false,
        standby_mode: StandbyMode::RegistryReady,
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());

    // Mount child #20 BEFORE its MaskSubtree parent #10 while recording is stopped.
    rec.register_node(NodeRegistration {
        own_privacy: Some(PrivacyLevel::SafeStatic),
        ..simple_node(
            1,
            20,
            Some(10),
            ViewKindTag::Text,
            [4.0, 4.0, 100.0, 20.0],
            None,
            Some("Send"),
        )
    });
    rec.register_node(NodeRegistration {
        own_privacy: Some(PrivacyLevel::MaskSubtree),
        ..simple_node(
            1,
            10,
            Some(0),
            ViewKindTag::View,
            [10.0, 20.0, 200.0, 80.0],
            Some("vault-card"),
            None,
        )
    });
    // Also mount a SafeStatic node outside the masked subtree with an allowlisted label.
    rec.register_node(NodeRegistration {
        own_privacy: Some(PrivacyLevel::SafeStatic),
        ..simple_node(
            1,
            30,
            Some(0),
            ViewKindTag::Button,
            [10.0, 120.0, 80.0, 36.0],
            Some("send-btn"),
            Some("Send"),
        )
    });

    // start_capture runs batch reindex_for_epoch and emits Keyframe for epoch 2.
    let ep = rec.start_capture();
    assert_eq!(ep, 2);

    // Register a new active node with non-allowlisted text to verify single-pass redaction.
    clock.advance_ms(10);
    rec.register_node(NodeRegistration {
        own_privacy: Some(PrivacyLevel::SafeStatic),
        ..simple_node(
            1,
            31,
            Some(0),
            ViewKindTag::Text,
            [10.0, 170.0, 120.0, 24.0],
            None,
            Some("Private user message"),
        )
    });

    let trace = rec.finish().unwrap();
    validate_trace_file(&trace, ImportLimits::default()).unwrap();

    let kf = trace
        .events
        .iter()
        .find_map(|ev| match &ev.payload {
            EventPayloadV3::Keyframe { state, .. } if ev.base.epoch == 2 => Some(state),
            _ => None,
        })
        .expect("epoch 2 keyframe must exist");

    assert!(
        kf.nodes.contains_key(&10),
        "MaskSubtree root #10 must be present"
    );
    assert!(
        !kf.nodes.contains_key(&20),
        "MaskSubtree interior child #20 must be stripped after batch reindex"
    );
    assert_eq!(kf.nodes[&10].privacy, PrivacyLevel::MaskSubtree);
    assert_eq!(kf.nodes[&30].privacy, PrivacyLevel::SafeStatic);
    assert_eq!(kf.nodes[&30].text.as_deref(), Some("Send"));
    assert!(!kf.nodes[&30].text_masked);

    let reg31 = trace
        .events
        .iter()
        .find_map(|ev| match &ev.payload {
            EventPayloadV3::RegisterNode {
                node_id: 31, text, ..
            } => text.as_ref(),
            _ => None,
        })
        .expect("active RegisterNode #31 must be emitted");
    assert_eq!(reg31.display, "[MASKED]");
    assert!(reg31.masked);
    assert_eq!(reg31.char_len, None);
}
