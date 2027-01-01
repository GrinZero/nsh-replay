use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use nsh_replay_nshm::{NodeRefHandle, ReplayNodeBridge};
use nsh_replay_protocol::{
    ActivationAction, ContainerEncoding, DEFAULT_ZSTD_LEVEL, GapCode, ImportLimits, Insets,
    MarkCode, MarkNamespace, NativeProbeNodeSnapshot, NodeStyle, PointerEventsMode, PointerPhase,
    PrivacyLevel, PrivacyPolicy, SurfaceDescriptor, SurfaceKind, TargetResolution, TextStyleMeta,
    TouchPhase, TraceFileV3, TraceImportOptions, ViewKindTag, ViewportState,
    decode_any_trace_bytes, decode_nshrec_zst, encode_nshrec_zst_with_encoding,
    import_nsh_test_trace, validate_trace_file,
};
use nsh_replay_recorder::{
    ManualClock, NodeRegistration, RecorderConfig, SessionRecorderV3, StandbyMode,
};

const SECRET_DRAFT_CANARY: &str = "CANARY_SUPER_LOOI_PRIVATE_KEY_90210";
const SECRET_PASSWORD_CANARY: &str = "CANARY_PASS_90210_SUPER_SECRET";

fn ts_meta(color: &str, font_size: f32, font_weight: u16) -> Option<Box<TextStyleMeta>> {
    Some(Box::new(TextStyleMeta {
        color: Some(color.to_string()),
        font_size: Some(font_size),
        font_weight: Some(font_weight),
        line_height: Some((font_size * 1.4).round()),
        text_align: None,
        no_wrap: false,
    }))
}

#[allow(clippy::too_many_arguments)]
fn reg_node(
    surface_id: u32,
    node_id: u32,
    parent: Option<u32>,
    view_kind: ViewKindTag,
    frame: [f32; 4],
    style: NodeStyle,
    role_code: Option<&str>,
    raw_test_id: Option<&str>,
    own_privacy: Option<PrivacyLevel>,
    raw_text: Option<&str>,
    text_style: Option<Box<TextStyleMeta>>,
    scroll_content: Option<[f32; 2]>,
    pointer_events: PointerEventsMode,
) -> NodeRegistration {
    NodeRegistration {
        surface_id,
        node_id,
        generation: 1,
        parent,
        view_kind,
        role_code: role_code.map(String::from),
        raw_test_id: raw_test_id.map(String::from),
        own_privacy,
        frame,
        style,
        raw_text: raw_text.map(String::from),
        text_style,
        scroll_content,
        modal: None,
        placeholder: None,
        pointer_events,
    }
}

/// Generates a rich multi-surface `format_version = 3` session covering:
/// - Surface #1 (MainWindow 390x844): Super-LOOI chat, MaskSubtree vault, password input
///   (`REDACTED (no length)`), transparent overlay click-swallow (`target=#88` vs `#92` Send),
///   on-demand NativeProbeL2 snapshot corroboration, explicit `safe_area` + `keyboard` insets
///   (`effective_bottom = max(34, 302) = 302`), offscreen reply `#70`, inertial scroll, and
///   optional evidence gap.
/// - Surface #2 (FloatingPanel 320x240): Concurrent floating inspector reusing numeric `node_id = 4`
///   to demonstrate strict `(surface_id, epoch, node_id, generation)` isolation!
fn run_v3_multi_surface_scenario(include_click_swallow_and_gap: bool) -> TraceFileV3 {
    let clock = Arc::new(ManualClock::new(0));
    let bridge = ReplayNodeBridge::new();

    let policy = PrivacyPolicy::default()
        .with_safe_static_label("Super-LOOI")
        .with_safe_static_label("Online")
        .with_safe_static_label("标记问题")
        .with_safe_static_label("Agent #1 · Streaming")
        .with_safe_static_label("Agent #1 · Done")
        .with_safe_static_label("Agent #2 · Done (returned first)")
        .with_safe_static_label("Agent #1 · Offscreen Reply")
        .with_safe_static_label("发送")
        .with_safe_static_label("Send")
        .with_safe_static_label("Floating Inspector")
        .with_safe_static_label("Surface #2 · Isolated")
        .with_safe_static_label("Sync Probe")
        .with_safe_static_label("Private Vault");

    let main_vp = ViewportState {
        w: 390.0,
        h: 844.0,
        insets: Insets {
            safe_area: [47.0, 0.0, 34.0, 0.0],
            keyboard: [0.0, 0.0, 0.0, 0.0],
        },
        scale_factor: 3.0,
    };

    let floating_vp = ViewportState {
        w: 320.0,
        h: 240.0,
        insets: Insets::default(),
        scale_factor: 2.0,
    };

    let cfg = RecorderConfig {
        session_id: if include_click_swallow_and_gap {
            "sess_super_looi_v3_diag".to_string()
        } else {
            "sess_super_looi_v3_clean".to_string()
        },
        app_version: "super-looi 0.10.0 (0-patch)".to_string(),
        platform: "iOS 26.3 / macOS 26 (0-Patch TSX L1 + Native Probe L2)".to_string(),
        title: if include_click_swallow_and_gap {
            "Super-LOOI · 多窗口 / 透明遮罩吞点击 / 键盘遮挡 / 密码零长度".to_string()
        } else {
            "Super-LOOI · 多窗口无缺口对照会话".to_string()
        },
        initial_surfaces: vec![SurfaceDescriptor {
            surface_id: 1,
            window_instance: 1,
            space_id: 1,
            root: 0,
            kind: SurfaceKind::MainWindow,
            label_code: "main_chat".to_string(),
            viewport: main_vp.clone(),
        }],
        start_active: true,
        standby_mode: StandbyMode::RegistryReady,
        privacy_policy: policy,
        ..Default::default()
    };

    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());

    // Helper to bind NodeRef in our zero-patch bridge for Surface 1
    let bind_s1 = |id: u32, role: &str, tid: Option<&str>, priv_lvl: PrivacyLevel| {
        bridge.bind(
            1,
            NodeRefHandle(id),
            Some(role.to_string()),
            tid.map(String::from),
            priv_lvl,
        );
    };

    // -------------------------------------------------------------------------
    // Surface #1: Main Chat Window layout
    // -------------------------------------------------------------------------
    rec.register_node(reg_node(
        1,
        10,
        Some(0),
        ViewKindTag::View,
        [0.0, 0.0, 390.0, 844.0],
        NodeStyle {
            bg: Some("#0B0E14FF".to_string()),
            ..Default::default()
        },
        Some("surface_root"),
        Some("chat-root"),
        Some(PrivacyLevel::SafeStatic),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));

    // Header
    rec.register_node(reg_node(
        1,
        20,
        Some(10),
        ViewKindTag::View,
        [0.0, 47.0, 390.0, 54.0],
        NodeStyle {
            bg: Some("#131823FF".to_string()),
            border_color: Some("#232B3DFF".to_string()),
            border_width: 1.0,
            ..Default::default()
        },
        Some("header"),
        None,
        Some(PrivacyLevel::SafeStatic),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));
    rec.register_node(reg_node(
        1,
        21,
        Some(20),
        ViewKindTag::Text,
        [16.0, 14.0, 140.0, 24.0],
        NodeStyle::default(),
        Some("title"),
        Some("nsh-replay:safe-static"),
        Some(PrivacyLevel::SafeStatic),
        Some("Super-LOOI"),
        ts_meta("#F8FAFCFF", 16.0, 700),
        None,
        PointerEventsMode::None,
    ));
    rec.register_node(reg_node(
        1,
        23,
        Some(20),
        ViewKindTag::Text,
        [152.0, 18.0, 64.0, 18.0],
        NodeStyle::default(),
        Some("status"),
        Some("nsh-replay:safe-static"),
        Some(PrivacyLevel::SafeStatic),
        Some("Online"),
        ts_meta("#34D399FF", 12.0, 600),
        None,
        PointerEventsMode::None,
    ));
    bind_s1(25, "button", Some("bookmark-btn"), PrivacyLevel::SafeStatic);
    rec.register_node(reg_node(
        1,
        25,
        Some(20),
        ViewKindTag::Button,
        [292.0, 11.0, 82.0, 32.0],
        NodeStyle {
            bg: Some("#291E12FF".to_string()),
            border_color: Some("#D97706FF".to_string()),
            border_width: 1.0,
            radius: 8.0,
            ..Default::default()
        },
        Some("button"),
        Some("bookmark-btn"),
        Some(PrivacyLevel::SafeStatic),
        Some("标记问题"),
        ts_meta("#FBBF24FF", 12.0, 600),
        None,
        PointerEventsMode::Auto,
    ));

    // Scroll List #30
    bind_s1(
        30,
        "scroll_list",
        Some("chat-scroll"),
        PrivacyLevel::MaskText,
    );
    rec.register_node(reg_node(
        1,
        30,
        Some(10),
        ViewKindTag::Scroll,
        [0.0, 101.0, 390.0, 625.0],
        NodeStyle {
            bg: Some("#0B0E14FF".to_string()),
            overflow_hidden: true,
            ..Default::default()
        },
        Some("scroll_list"),
        Some("chat-scroll"),
        Some(PrivacyLevel::SafeStatic),
        None,
        None,
        Some([390.0, 620.0]),
        PointerEventsMode::Auto,
    ));

    // Sensitive MaskSubtree Vault Card #40
    bind_s1(
        40,
        "sensitive_vault",
        Some("vault-card"),
        PrivacyLevel::MaskSubtree,
    );
    rec.register_node(reg_node(
        1,
        40,
        Some(30),
        ViewKindTag::View,
        [16.0, 16.0, 358.0, 84.0],
        NodeStyle {
            bg: Some("#2A1F10FF".to_string()),
            border_color: Some("#F59E0BFF".to_string()),
            border_width: 1.0,
            radius: 12.0,
            ..Default::default()
        },
        Some("sensitive_vault"),
        Some("vault-card"),
        Some(PrivacyLevel::MaskSubtree),
        Some("Private Vault"),
        ts_meta("#FDE68AFF", 12.0, 700),
        None,
        PointerEventsMode::Auto,
    ));
    // Inner child #41 MUST be stripped before crossing threads!
    rec.register_node(reg_node(
        1,
        41,
        Some(40),
        ViewKindTag::Text,
        [12.0, 36.0, 320.0, 24.0],
        NodeStyle::default(),
        Some("secret"),
        None,
        None,
        Some(SECRET_DRAFT_CANARY),
        ts_meta("#FEF3C7FF", 12.0, 400),
        None,
        PointerEventsMode::None,
    ));

    // Secure Password Field #95 (OUTSIDE MaskSubtree — still 100% zero length leakage!)
    bind_s1(
        95,
        "password_input",
        Some("password-input"),
        PrivacyLevel::MaskText,
    );
    rec.register_node(reg_node(
        1,
        95,
        Some(30),
        ViewKindTag::Input,
        [16.0, 114.0, 358.0, 42.0],
        NodeStyle {
            bg: Some("#161B26FF".to_string()),
            border_color: Some("#334155FF".to_string()),
            border_width: 1.0,
            radius: 10.0,
            ..Default::default()
        },
        Some("password_input"),
        Some("password-input"),
        Some(PrivacyLevel::MaskText),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));

    // User Message #50
    rec.register_node(reg_node(
        1,
        50,
        Some(30),
        ViewKindTag::View,
        [72.0, 172.0, 302.0, 66.0],
        NodeStyle {
            bg: Some("#1D4ED8FF".to_string()),
            radius: 14.0,
            ..Default::default()
        },
        Some("message_user"),
        None,
        Some(PrivacyLevel::MaskText),
        Some(SECRET_DRAFT_CANARY),
        ts_meta("#FFFFFFFF", 13.0, 400),
        None,
        PointerEventsMode::Auto,
    ));

    // Agent #1 Reply #53
    rec.register_node(reg_node(
        1,
        53,
        Some(30),
        ViewKindTag::View,
        [16.0, 252.0, 312.0, 96.0],
        NodeStyle {
            bg: Some("#161C29FF".to_string()),
            border_color: Some("#283449FF".to_string()),
            border_width: 1.0,
            radius: 14.0,
            ..Default::default()
        },
        Some("message_agent"),
        None,
        Some(PrivacyLevel::SafeStatic),
        Some("Agent #1 · Done"),
        ts_meta("#93C5FDFF", 12.0, 600),
        None,
        PointerEventsMode::Auto,
    ));

    // Agent #2 Reply #63 (Concurrent request #2 finishing first!)
    rec.register_node(reg_node(
        1,
        63,
        Some(30),
        ViewKindTag::View,
        [16.0, 362.0, 312.0, 92.0],
        NodeStyle {
            bg: Some("#142236FF".to_string()),
            border_color: Some("#2563EBFF".to_string()),
            border_width: 1.0,
            radius: 14.0,
            ..Default::default()
        },
        Some("message_agent"),
        None,
        Some(PrivacyLevel::SafeStatic),
        Some("Agent #2 · Done (returned first)"),
        ts_meta("#60A5FAFF", 12.0, 600),
        None,
        PointerEventsMode::Auto,
    ));

    // Composer Bar #90 + Input #91 + Send Button #92 (with NodeId = 4 for cross-surface isolation!)
    rec.register_node(reg_node(
        1,
        90,
        Some(10),
        ViewKindTag::View,
        [0.0, 726.0, 390.0, 84.0],
        NodeStyle {
            bg: Some("#131823FF".to_string()),
            border_color: Some("#232B3DFF".to_string()),
            border_width: 1.0,
            ..Default::default()
        },
        Some("composer"),
        Some("chat-composer"),
        Some(PrivacyLevel::SafeStatic),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));
    bind_s1(91, "text_input", Some("chat-input"), PrivacyLevel::MaskText);
    rec.register_node(reg_node(
        1,
        91,
        Some(90),
        ViewKindTag::Input,
        [14.0, 14.0, 282.0, 42.0],
        NodeStyle {
            bg: Some("#0F141EFF".to_string()),
            border_color: Some("#334155FF".to_string()),
            border_width: 1.0,
            radius: 10.0,
            ..Default::default()
        },
        Some("text_input"),
        Some("chat-input"),
        Some(PrivacyLevel::MaskText),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));
    bind_s1(4, "button", Some("send-btn"), PrivacyLevel::SafeStatic);
    rec.register_node(reg_node(
        1,
        4,
        Some(90),
        ViewKindTag::Button,
        [306.0, 14.0, 70.0, 42.0],
        NodeStyle {
            bg: Some("#2563EBFF".to_string()),
            radius: 10.0,
            ..Default::default()
        },
        Some("button"),
        Some("send-btn"),
        Some(PrivacyLevel::SafeStatic),
        Some("发送"),
        ts_meta("#FFFFFFFF", 13.0, 700),
        None,
        PointerEventsMode::Auto,
    ));

    // -------------------------------------------------------------------------
    // t = 0.60 s: Open Surface #2 (FloatingPanel 320x240) ALSO containing node_id = 4!
    // -------------------------------------------------------------------------
    clock.advance_ms(600);
    rec.register_surface(SurfaceDescriptor {
        surface_id: 2,
        window_instance: 2,
        space_id: 2,
        root: 0,
        kind: SurfaceKind::FloatingPanel,
        label_code: "floating_panel".to_string(),
        viewport: floating_vp,
    });
    bridge.bind(
        2,
        NodeRefHandle(4),
        Some("button".to_string()),
        Some("floating-close-btn".to_string()),
        PrivacyLevel::SafeStatic,
    );
    rec.register_node(reg_node(
        2,
        10,
        Some(0),
        ViewKindTag::View,
        [0.0, 0.0, 320.0, 240.0],
        NodeStyle {
            bg: Some("#111827FF".to_string()),
            border_color: Some("#374151FF".to_string()),
            border_width: 1.0,
            radius: 14.0,
            ..Default::default()
        },
        Some("surface_root"),
        Some("floating-panel"),
        Some(PrivacyLevel::SafeStatic),
        None,
        None,
        None,
        PointerEventsMode::Auto,
    ));
    rec.register_node(reg_node(
        2,
        11,
        Some(10),
        ViewKindTag::Text,
        [16.0, 16.0, 220.0, 24.0],
        NodeStyle::default(),
        Some("title"),
        Some("nsh-replay:safe-static"),
        Some(PrivacyLevel::SafeStatic),
        Some("Floating Inspector"),
        ts_meta("#F9FAFBFF", 15.0, 700),
        None,
        PointerEventsMode::None,
    ));
    rec.register_node(reg_node(
        2,
        12,
        Some(10),
        ViewKindTag::Text,
        [16.0, 52.0, 288.0, 48.0],
        NodeStyle {
            bg: Some("#1F2937FF".to_string()),
            radius: 10.0,
            ..Default::default()
        },
        Some("status"),
        Some("floating-status"),
        Some(PrivacyLevel::SafeStatic),
        Some("Surface #2 · Isolated"),
        ts_meta("#34D399FF", 12.0, 600),
        None,
        PointerEventsMode::None,
    ));
    // Surface #2 also has node_id = 4 — completely isolated from Surface #1's Send button #4!
    rec.register_node(reg_node(
        2,
        4,
        Some(10),
        ViewKindTag::Button,
        [16.0, 174.0, 128.0, 40.0],
        NodeStyle {
            bg: Some("#059669FF".to_string()),
            radius: 10.0,
            ..Default::default()
        },
        Some("button"),
        Some("floating-close-btn"),
        Some(PrivacyLevel::SafeStatic),
        Some("Sync Probe"),
        ts_meta("#FFFFFFFF", 13.0, 600),
        None,
        PointerEventsMode::Auto,
    ));

    // Tap on Surface #2 node #4
    clock.advance_ms(220);
    let (s2_ref, s2_res, _) = bridge.resolve_touch_target(2, 4);
    rec.record_touch(
        2,
        TouchPhase::Start,
        1,
        78.0,
        194.0,
        Some([62.0, 20.0]),
        s2_ref,
        s2_res,
    );
    rec.record_activation(2, s2_ref.unwrap(), s2_ref, ActivationAction::Press, None);

    // -------------------------------------------------------------------------
    // t = 1.20 s: Password entry (multiple keystrokes -> collapsed to ONE redacted event, ZERO length!)
    // + Sensitive vault tap & continuous move (fine coords stripped!)
    // -------------------------------------------------------------------------
    clock.advance_ms(380);
    for idx in 1..=SECRET_PASSWORD_CANARY.len() {
        clock.advance_ms(15);
        rec.record_input_state(1, 95, 1, true, true, false, Some("password-input"), || {
            Some(idx as u32)
        });
    }

    clock.advance_ms(200);
    // Continuous pointer move inside Vault #40 MUST be dropped!
    rec.record_pointer(
        1,
        PointerPhase::Move,
        118.4,
        142.9,
        Some(nsh_replay_protocol::NodeRefId {
            node_id: 41,
            generation: 1,
        }),
    );
    // Discrete tap inside Vault #40 snaps to container center!
    rec.record_touch(
        1,
        TouchPhase::Start,
        1,
        118.4,
        142.9,
        Some([90.0, 30.0]),
        Some(nsh_replay_protocol::NodeRefId {
            node_id: 41,
            generation: 1,
        }),
        TargetResolution::NodeRefExact,
    );

    // -------------------------------------------------------------------------
    // t = 2.40 s: Concurrent Agent #1 and #2 requests (#2 finishes before #1!)
    // -------------------------------------------------------------------------
    clock.advance_ms(400);
    rec.record_mark(1, MarkNamespace::Chat, MarkCode::Send, Some(1));
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::RequestStart, Some(1));
    clock.advance_ms(180);
    rec.record_mark(1, MarkNamespace::Chat, MarkCode::Send, Some(2));
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::RequestStart, Some(2));
    clock.advance_ms(260);
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::FirstOutput, Some(2));
    clock.advance_ms(320);
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::Finish, Some(2));
    clock.advance_ms(240);
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::FirstOutput, Some(1));

    // -------------------------------------------------------------------------
    // t = 3.80 s: Keyboard opens (explicit safe_area=34, keyboard=302 -> effective=302)
    // Latest Agent #1 reply #70 mounts below keyboard occlusion line!
    // -------------------------------------------------------------------------
    clock.advance_ms(380);
    let kb_vp = ViewportState {
        w: 390.0,
        h: 844.0,
        insets: Insets {
            safe_area: [47.0, 0.0, 34.0, 0.0],
            keyboard: [0.0, 0.0, 302.0, 0.0],
        },
        scale_factor: 3.0,
    };
    rec.record_viewport_insets(1, kb_vp.clone());

    rec.update_node(1, 30, 1, None, None, None, Some([390.0, 880.0]), None);
    rec.register_node(reg_node(
        1,
        70,
        Some(30),
        ViewKindTag::View,
        [16.0, 470.0, 326.0, 128.0],
        NodeStyle {
            bg: Some("#1E293BFF".to_string()),
            border_color: Some("#38BDF8FF".to_string()),
            border_width: 1.5,
            radius: 14.0,
            ..Default::default()
        },
        Some("message_anchor"),
        Some("latest-reply"),
        Some(PrivacyLevel::SafeStatic),
        Some("Agent #1 · Offscreen Reply"),
        ts_meta("#7DD3FCFF", 12.0, 700),
        None,
        PointerEventsMode::Auto,
    ));
    rec.record_mark(1, MarkNamespace::Agent, MarkCode::Finish, Some(1));

    // -------------------------------------------------------------------------
    // t = 4.60 s: Transparent Overlay Click-Swallow Incident!
    // Invisible overlay #88 covers Send button #4 (pointerEvents=auto); user taps (340, 760)
    // expecting Send (#4), but TouchStart hits #88 and NO Activation occurs on #4!
    // -------------------------------------------------------------------------
    if include_click_swallow_and_gap {
        clock.set_us(4_650_000);
        bind_s1(
            88,
            "overlay",
            Some("transparent-overlay"),
            PrivacyLevel::MaskText,
        );
        rec.register_node(reg_node(
            1,
            88,
            Some(10),
            ViewKindTag::Overlay,
            [260.0, 710.0, 130.0, 100.0],
            NodeStyle {
                bg: Some("#EF444424".to_string()),
                border_color: Some("#F87171AA".to_string()),
                border_width: 1.0,
                radius: 8.0,
                opacity: 0.9,
                ..Default::default()
            },
            Some("overlay"),
            Some("transparent-overlay"),
            Some(PrivacyLevel::MaskText),
            None,
            None,
            None,
            PointerEventsMode::Auto,
        ));

        // Smooth pointer glide to Send button, then click intercepted by overlay #88!
        clock.advance_ms(120);
        rec.record_pointer(1, PointerPhase::Move, 220.0, 680.0, None);
        clock.advance_ms(45);
        rec.record_pointer(1, PointerPhase::Move, 290.0, 730.0, None);
        clock.advance_ms(45);
        rec.record_pointer(1, PointerPhase::Down, 340.0, 760.0, None);

        let (hit_ref, hit_res, _) = bridge.resolve_touch_target(1, 88);
        rec.record_touch(
            1,
            TouchPhase::Start,
            1,
            340.0,
            760.0,
            Some([80.0, 50.0]),
            hit_ref,
            hit_res,
        );
        // Trigger on-demand L2 Native Probe corroborating overlay #88 sitting above Send #4 in Z-order!
        clock.advance_ms(40);
        rec.record_native_snapshot(
            1,
            rec.current_epoch(),
            kb_vp,
            vec![
                NativeProbeNodeSnapshot {
                    native_local_id: 1,
                    parent_native_id: None,
                    linked_node_id: Some(0),
                    kind: ViewKindTag::Root,
                    test_id_code: None,
                    privacy: PrivacyLevel::MaskText,
                    frame: [0.0, 0.0, 390.0, 844.0],
                    hidden: false,
                    alpha: 1.0,
                    clips_to_bounds: true,
                    z_order: 0,
                },
                NativeProbeNodeSnapshot {
                    native_local_id: 2,
                    parent_native_id: Some(1),
                    linked_node_id: Some(4),
                    kind: ViewKindTag::Button,
                    test_id_code: Some("send-btn".to_string()),
                    privacy: PrivacyLevel::SafeStatic,
                    frame: [306.0, 740.0, 70.0, 42.0],
                    hidden: false,
                    alpha: 1.0,
                    clips_to_bounds: false,
                    z_order: 8,
                },
                NativeProbeNodeSnapshot {
                    native_local_id: 3,
                    parent_native_id: Some(1),
                    linked_node_id: Some(88),
                    kind: ViewKindTag::Overlay,
                    test_id_code: Some("transparent-overlay".to_string()),
                    privacy: PrivacyLevel::MaskText,
                    frame: [260.0, 710.0, 130.0, 100.0],
                    hidden: false,
                    alpha: 0.14,
                    clips_to_bounds: false,
                    z_order: 12,
                },
            ],
            false,
            None,
        );
    }

    // -------------------------------------------------------------------------
    // t = 5.10 s: QA Bookmark right at the incident (keyboard occlusion + overlay swallow)
    // -------------------------------------------------------------------------
    clock.set_us(5_100_000);
    rec.record_mark(1, MarkNamespace::Qa, MarkCode::Bookmark, None);

    // -------------------------------------------------------------------------
    // t = 6.20 s: User dismisses overlay, scrolls list down to reveal Agent #1 reply #70
    // -------------------------------------------------------------------------
    clock.set_us(6_100_000);
    if include_click_swallow_and_gap {
        rec.unregister_node(1, 88, 1);
    }
    rec.record_pointer(1, PointerPhase::Scroll, 195.0, 420.0, None);
    rec.record_scroll(
        1,
        30,
        1,
        [0.0, 96.0],
        Some([390.0, 625.0]),
        Some([390.0, 880.0]),
        1.0,
        false,
    );
    clock.advance_ms(80);
    rec.record_pointer(1, PointerPhase::Scroll, 195.0, 320.0, None);
    rec.record_scroll(
        1,
        30,
        1,
        [0.0, 248.0],
        Some([390.0, 625.0]),
        Some([390.0, 880.0]),
        1.0,
        true,
    );

    // -------------------------------------------------------------------------
    // t = 7.20 s: Optional bounded-queue overflow Gap demonstration
    // -------------------------------------------------------------------------
    if include_click_swallow_and_gap {
        clock.set_us(7_200_000);
        rec.record_gap(1, GapCode::Overflow, 18);
    }

    rec.finish().expect("finish v3 recorder")
}

/// Generates a real redacted L3 `nsh test --trace` sample demonstrating overlay interception
/// and zero-length password redaction.
fn build_l3_trace_sample() -> TraceFileV3 {
    let raw_trace = [
        "── mount: 14 items".to_string(),
        "   Create { id: 1, kind: View }".to_string(),
        "   Insert { parent: 0, child: 1, before: None }".to_string(),
        "   Frame { id: 1, x: 0, y: 0, w: 390, h: 844 }".to_string(),
        "   Create { id: 4, kind: Button }".to_string(),
        "   Insert { parent: 1, child: 4, before: None }".to_string(),
        "   ViewProps { id: 4, test_id: Some(\"send-btn\") }".to_string(),
        "   Frame { id: 4, x: 290, y: 740, w: 84, h: 40 }".to_string(),
        "   Create { id: 6, kind: Overlay }".to_string(),
        "   Insert { parent: 1, child: 6, before: None }".to_string(),
        "   ViewProps { id: 6, test_id: Some(\"transparent-overlay\") }".to_string(),
        "   Frame { id: 6, x: 260, y: 720, w: 120, h: 80 }".to_string(),
        "   Create { id: 8, kind: Input }".to_string(),
        "   Insert { parent: 1, child: 8, before: None }".to_string(),
        "   Input { id: 8, secure: true }".to_string(),
        format!("── type(id:password, \"{SECRET_PASSWORD_CANARY}\"): 1 items"),
        format!("   InputValue {{ id: 8, text: \"{SECRET_PASSWORD_CANARY}\", count: 30 }}"),
        "── press(id:send, 320, 760): 2 items".to_string(),
        "   Frame { id: 8, x: 16, y: 120, w: 358, h: 42 }".to_string(),
        format!("   Text {{ id: 9, text: \"{SECRET_DRAFT_CANARY}\", content: 320x18 @ 0,0 }}"),
    ]
    .join("\n");

    let (trace, _report) = import_nsh_test_trace(
        &raw_trace,
        TraceImportOptions {
            target: "ios-simulator".to_string(),
            nsh_rev: "0.11.1".to_string(),
            session_id: "sess_dev_trace_l3_sample".to_string(),
            ..Default::default()
        },
    )
    .expect("import L3 trace sample");
    trace
}

fn write_and_verify(trace: &TraceFileV3, json_path: &Path, zst_path: Option<&Path>, label: &str) {
    let report = validate_trace_file(trace, ImportLimits::default()).expect("valid v3 trace");
    SessionRecorderV3::export_atomic_json(trace, json_path).expect("export json");

    let json_text = std::fs::read_to_string(json_path).expect("read json");
    assert!(
        !json_text.contains(SECRET_DRAFT_CANARY),
        "CANARY leaked into {label}!"
    );
    assert!(
        !json_text.contains(SECRET_PASSWORD_CANARY),
        "PASSWORD CANARY leaked into {label}!"
    );
    assert!(
        !json_text.contains("charLen"),
        "charLen leaked into {label}!"
    );

    if let Some(zst) = zst_path {
        let t0 = Instant::now();
        let zst_bytes =
            encode_nshrec_zst_with_encoding(trace, ContainerEncoding::Json, DEFAULT_ZSTD_LEVEL)
                .expect("encode zst");
        let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;
        std::fs::write(zst, &zst_bytes).expect("write zst");

        let t1 = Instant::now();
        let (decoded, header, _) =
            decode_nshrec_zst(&zst_bytes, ImportLimits::default()).expect("decode zst");
        let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(decoded, *trace);
        assert_eq!(header.major, 3);

        println!(
            "[{label}] format_version=3 OK | surfaces={} events={} gaps={} | JSON={} B -> .nshrec.zst={} B ({:.2}x) | enc={:.2}ms dec={:.2}ms",
            report.surface_count,
            report.event_count,
            report.gap_count,
            json_text.len(),
            zst_bytes.len(),
            json_text.len() as f64 / zst_bytes.len().max(1) as f64,
            enc_ms,
            dec_ms
        );
    } else {
        println!(
            "[{label}] format_version=3 OK | surfaces={} events={} gaps={} | JSON={} B",
            report.surface_count,
            report.event_count,
            report.gap_count,
            json_text.len()
        );
    }
}

fn cmd_import_trace(args: &[String]) {
    let mut target = "headless".to_string();
    let mut nsh_rev = "unknown".to_string();
    let mut input_path = "-".to_string();
    let mut output_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" if i + 1 < args.len() => {
                target = args[i + 1].clone();
                i += 2;
            }
            "--nsh-rev" if i + 1 < args.len() => {
                nsh_rev = args[i + 1].clone();
                i += 2;
            }
            "--input" if i + 1 < args.len() => {
                input_path = args[i + 1].clone();
                i += 2;
            }
            "--output" if i + 1 < args.len() => {
                output_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            other => {
                eprintln!("Unknown argument for import-trace: {other}");
                std::process::exit(2);
            }
        }
    }

    let raw = if input_path == "-" {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .expect("read trace from stdin");
        buf
    } else {
        std::fs::read_to_string(&input_path).expect("read trace file")
    };

    let (trace, report) = import_nsh_test_trace(
        &raw,
        TraceImportOptions {
            target,
            nsh_rev,
            ..Default::default()
        },
    )
    .expect("import_nsh_test_trace failed");

    validate_trace_file(&trace, ImportLimits::default()).expect("imported v3 trace validation");

    let out = output_path.unwrap_or_else(|| PathBuf::from("imported-trace.nshrec.zst"));
    if out.extension().and_then(|e| e.to_str()) == Some("json") {
        SessionRecorderV3::export_atomic_json(&trace, &out).expect("write json");
    } else {
        SessionRecorderV3::export_atomic_zst(&trace, &out).expect("write zst");
    }

    println!(
        "[import-trace OK] batches={} items={} redacted_text={} redacted_input={} gaps={} -> {}",
        report.batches_parsed,
        report.items_parsed,
        report.redacted_text_items,
        report.redacted_input_items,
        report.gaps_emitted,
        out.display()
    );
}

fn cmd_convert(input: &Path, output: &Path) {
    let raw = std::fs::read(input).expect("read input trace");
    let (trace, _, report) =
        decode_any_trace_bytes(&raw, ImportLimits::default()).expect("decode & validate trace");
    if output.extension().and_then(|e| e.to_str()) == Some("json") {
        SessionRecorderV3::export_atomic_json(&trace, output).expect("write json");
    } else {
        SessionRecorderV3::export_atomic_zst(&trace, output).expect("write zst");
    }
    println!(
        "[convert OK] {} -> {} (events={}, surfaces={}, upgraded_from_v2={})",
        input.display(),
        output.display(),
        report.event_count,
        report.surface_count,
        report.upgraded_from_v2
    );
}

fn cmd_validate(input: &Path) {
    let raw = std::fs::read(input).expect("read trace");
    let (trace, header, report) =
        decode_any_trace_bytes(&raw, ImportLimits::default()).expect("validate trace");
    println!(
        "[validate OK] {} | schema=v{} | container={} | surfaces={} events={} gaps={} upgraded_from_v2={}",
        input.display(),
        trace.version,
        header.map_or("json".to_string(), |h| format!(
            "NSHR v{}.{}",
            h.major, h.minor
        )),
        report.surface_count,
        report.event_count,
        report.gap_count,
        report.upgraded_from_v2
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 2 {
        match args[1].as_str() {
            "import-trace" => {
                cmd_import_trace(&args[2..]);
                return;
            }
            "convert" | "--convert" if args.len() == 4 => {
                cmd_convert(Path::new(&args[2]), Path::new(&args[3]));
                return;
            }
            "validate" if args.len() == 3 => {
                cmd_validate(Path::new(&args[2]));
                return;
            }
            "--help" | "-h" => {
                println!("Usage:");
                println!(
                    "  nsh-replay-demo                                     # Generate format_version=3 demo fixtures"
                );
                println!(
                    "  nsh-replay-demo import-trace [--target ios] [--nsh-rev sha] [--input -|file] [--output out.nshrec.zst]"
                );
                println!(
                    "  nsh-replay-demo convert <in> <out>                  # Convert / upgrade v2 or v3 trace"
                );
                println!(
                    "  nsh-replay-demo validate <file>                     # Validate v3 or v2 trace"
                );
                return;
            }
            _ => {}
        }
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    let diag = run_v3_multi_surface_scenario(true);
    write_and_verify(
        &diag,
        &root.join("demo.nshrec.json"),
        Some(&root.join("demo.nshrec.zst")),
        "demo-v3-diag",
    );

    let clean = run_v3_multi_surface_scenario(false);
    write_and_verify(
        &clean,
        &root.join("web/src/demo-clean.nshrec.json"),
        None,
        "demo-v3-clean",
    );

    let l3 = build_l3_trace_sample();
    write_and_verify(
        &l3,
        &root.join("web/src/demo-trace-l3.nshrec.json"),
        None,
        "demo-v3-trace-l3",
    );
}
