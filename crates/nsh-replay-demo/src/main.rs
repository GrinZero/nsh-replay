use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use nsh_core::{
    ApproxTextEngine, Core, Op as CoreOp, Points, Prop, ROOT_ID, Style, StylePatch, StyleValue,
    Tag, geometry::Size,
};
use nsh_replay_protocol::{
    ContainerEncoding, DEFAULT_ZSTD_LEVEL, GapCode, ImportLimits, MarkCode, MarkNamespace,
    PointerPhase, PrivacyPolicy, TraceFileV2, ViewportState, decode_nshrec_zst,
    encode_nshrec_zst_with_encoding, validate_trace_bytes, validate_trace_file,
};
use nsh_replay_recorder::{
    ManualClock, NoopMountSink, ObservingMountSink, RecorderConfig, SessionRecorder,
};

const SECRET_DRAFT_CANARY: &str = "CANARY_SUPER_LOOI_PRIVATE_KEY_90210";

fn size_pt(w: f32, h: f32) -> Size<Points> {
    Size {
        width: Points(w),
        height: Points(h),
    }
}

fn make_style(props: &[(&str, StyleValue<'_>)]) -> Box<Style> {
    let mut style = Style::default();
    for (k, v) in props {
        style.set(k, *v).unwrap_or_else(|e| panic!("invalid style {k}: {e:?}"));
    }
    Box::new(style)
}

fn apply_style(core: &mut Core<ApproxTextEngine>, id: u32, props: &[(&str, StyleValue<'_>)]) {
    core.apply(CoreOp::SetStyle {
        id,
        style: make_style(props),
        patch: StylePatch::default(),
    })
    .expect("SetStyle");
}

fn create_view(
    core: &mut Core<ApproxTextEngine>,
    id: u32,
    parent: u32,
    props: &[(&str, StyleValue<'_>)],
    test_id: Option<&str>,
) {
    core.apply(CoreOp::Create {
        id,
        tag: Tag::View,
    })
    .unwrap();
    apply_style(core, id, props);
    if let Some(tid) = test_id {
        core.apply(CoreOp::SetProp {
            id,
            prop: Prop::TestId(Some(Arc::from(tid))),
        })
        .unwrap();
    }
    core.apply(CoreOp::Insert {
        parent,
        child: id,
        before: None,
    })
    .unwrap();
}

fn create_text(
    core: &mut Core<ApproxTextEngine>,
    id: u32,
    raw_text_id: u32,
    parent: u32,
    text: &str,
    props: &[(&str, StyleValue<'_>)],
    test_id: Option<&str>,
) {
    core.apply(CoreOp::Create {
        id,
        tag: Tag::Text,
    })
    .unwrap();
    apply_style(core, id, props);
    if let Some(tid) = test_id {
        core.apply(CoreOp::SetProp {
            id,
            prop: Prop::TestId(Some(Arc::from(tid))),
        })
        .unwrap();
    }
    core.apply(CoreOp::CreateText {
        id: raw_text_id,
        text: text.to_string(),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: id,
        child: raw_text_id,
        before: None,
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent,
        child: id,
        before: None,
    })
    .unwrap();
}

struct ChatIds;
impl ChatIds {
    const PAGE: u32 = 10;
    const HEADER: u32 = 20;
    const HEADER_TITLE: u32 = 21;
    const HEADER_TITLE_RAW: u32 = 22;
    const HEADER_STATUS: u32 = 23;
    const HEADER_STATUS_RAW: u32 = 24;
    const BOOKMARK_BTN: u32 = 25;
    const BOOKMARK_BTN_TXT: u32 = 26;
    const BOOKMARK_BTN_RAW: u32 = 27;

    const SCROLL: u32 = 30;
    const WELCOME_CARD: u32 = 31;
    const WELCOME_BADGE: u32 = 32;
    const WELCOME_BADGE_RAW: u32 = 33;
    const WELCOME_BODY: u32 = 34;
    const WELCOME_BODY_RAW: u32 = 35;

    const VAULT_CARD: u32 = 40;
    const VAULT_INNER_SECRET: u32 = 41;
    const VAULT_INNER_SECRET_RAW: u32 = 42;

    const MSG1_USER: u32 = 50;
    const MSG1_USER_TXT: u32 = 51;
    const MSG1_USER_RAW: u32 = 52;
    const MSG1_AGENT: u32 = 53;
    const MSG1_AGENT_BADGE: u32 = 54;
    const MSG1_AGENT_BADGE_RAW: u32 = 55;
    const MSG1_AGENT_TXT: u32 = 56;
    const MSG1_AGENT_RAW: u32 = 57;

    const MSG2_USER: u32 = 60;
    const MSG2_USER_TXT: u32 = 61;
    const MSG2_USER_RAW: u32 = 62;
    const MSG2_AGENT: u32 = 63;
    const MSG2_AGENT_BADGE: u32 = 64;
    const MSG2_AGENT_BADGE_RAW: u32 = 65;
    const MSG2_AGENT_TXT: u32 = 66;
    const MSG2_AGENT_RAW: u32 = 67;

    const MSG1_DETAIL_CARD: u32 = 70;
    const MSG1_DETAIL_BADGE: u32 = 71;
    const MSG1_DETAIL_BADGE_RAW: u32 = 72;
    const MSG1_DETAIL_TXT: u32 = 73;
    const MSG1_DETAIL_RAW: u32 = 74;
    const MSG1_IMG: u32 = 75;

    const TOAST_BANNER: u32 = 80;
    const TOAST_TXT: u32 = 81;
    const TOAST_RAW: u32 = 82;

    const UNAPPLIED_CARD: u32 = 85;
    const UNAPPLIED_TXT: u32 = 86;
    const UNAPPLIED_RAW: u32 = 87;

    const COMPOSER_BAR: u32 = 90;
    const INPUT_BOX: u32 = 91;
    const SEND_BTN: u32 = 92;
    const SEND_BTN_TXT: u32 = 93;
    const SEND_BTN_RAW: u32 = 94;
}

/// Runs a real `nsh_core::Core` Super-LOOI style chat session and exports a v2 trace.
fn run_chat_scenario(include_unapplied_and_gap: bool) -> nsh_replay_protocol::TraceFileV2 {
    let clock = Arc::new(ManualClock::new(0));
    let policy = PrivacyPolicy::default()
        .with_safe_static_label("Super-LOOI")
        .with_safe_static_label("Online")
        .with_safe_static_label("标记问题")
        .with_safe_static_label("Agent")
        .with_safe_static_label("Agent #1 · Streaming")
        .with_safe_static_label("Agent #1 · Done")
        .with_safe_static_label("Agent #2 · Thinking...")
        .with_safe_static_label("Agent #2 · Done (returned first)")
        .with_safe_static_label("Agent #1 · Offscreen Reply")
        .with_safe_static_label("Sending...")
        .with_safe_static_label("发送")
        .with_safe_static_label("Pending Commit (Unapplied)");

    let config = RecorderConfig {
        session_id: if include_unapplied_and_gap {
            "sess_super_looi_chat_diag_v2".to_string()
        } else {
            "sess_super_looi_chat_clean_v2".to_string()
        },
        surface_id: 1,
        app_version: "super-looi 0.9.4-beta (412)".to_string(),
        platform: "iOS 18.2 (iPhone 16 Pro · 390×844 pt)".to_string(),
        title: if include_unapplied_and_gap {
            "Super-LOOI Chat · 并发响应 / 键盘遮挡 / 问题标记 / 证据缺失".to_string()
        } else {
            "Super-LOOI Chat · 完整无缺口对照会话".to_string()
        },
        initial_viewport: ViewportState {
            w: 390.0,
            h: 844.0,
            inset: [47.0, 0.0, 34.0, 0.0],
        },
        privacy_policy: policy,
        ..Default::default()
    };

    let recorder = SessionRecorder::start_with_clock(config, clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone());

    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));
    core.set_tree_order_tracking(true);

    // -------------------------------------------------------------------------
    // t = 0.00s: Initial mount of Super-LOOI chat screen (real Taffy layout!)
    // -------------------------------------------------------------------------
    create_view(
        &mut core,
        ChatIds::PAGE,
        ROOT_ID,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(844.0)),
            ("backgroundColor", StyleValue::Str("#0B0E14FF")),
            ("flexDirection", StyleValue::Str("column")),
            ("paddingTop", StyleValue::Number(47.0)),
        ],
        None,
    );

    // Top navigation bar
    create_view(
        &mut core,
        ChatIds::HEADER,
        ChatIds::PAGE,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(54.0)),
            ("backgroundColor", StyleValue::Str("#131823FF")),
            ("flexDirection", StyleValue::Str("row")),
            ("alignItems", StyleValue::Str("center")),
            ("justifyContent", StyleValue::Str("space-between")),
            ("paddingLeft", StyleValue::Number(16.0)),
            ("paddingRight", StyleValue::Number(16.0)),
            ("borderBottomWidth", StyleValue::Number(1.0)),
            ("borderBottomColor", StyleValue::Str("#242C3DFF")),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::HEADER_TITLE,
        ChatIds::HEADER_TITLE_RAW,
        ChatIds::HEADER,
        "Super-LOOI",
        &[
            ("width", StyleValue::Number(120.0)),
            ("height", StyleValue::Number(24.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_text(
        &mut core,
        ChatIds::HEADER_STATUS,
        ChatIds::HEADER_STATUS_RAW,
        ChatIds::HEADER,
        "Online",
        &[
            ("width", StyleValue::Number(58.0)),
            ("height", StyleValue::Number(22.0)),
            ("backgroundColor", StyleValue::Str("#133829FF")),
            ("borderRadius", StyleValue::Number(11.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_view(
        &mut core,
        ChatIds::BOOKMARK_BTN,
        ChatIds::HEADER,
        &[
            ("width", StyleValue::Number(84.0)),
            ("height", StyleValue::Number(30.0)),
            ("backgroundColor", StyleValue::Str("#3B1F2BFF")),
            ("borderRadius", StyleValue::Number(15.0)),
            ("alignItems", StyleValue::Str("center")),
            ("justifyContent", StyleValue::Str("center")),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::BOOKMARK_BTN_TXT,
        ChatIds::BOOKMARK_BTN_RAW,
        ChatIds::BOOKMARK_BTN,
        "标记问题",
        &[
            ("width", StyleValue::Number(68.0)),
            ("height", StyleValue::Number(18.0)),
        ],
        Some("nsh-replay:safe-static"),
    );

    // Scrollable chat thread container (clips children with overflow: hidden)
    core.apply(CoreOp::Create {
        id: ChatIds::SCROLL,
        tag: Tag::Scroll,
    })
    .unwrap();
    apply_style(
        &mut core,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(655.0)),
            ("overflow", StyleValue::Str("hidden")),
            ("flexDirection", StyleValue::Str("column")),
            ("paddingLeft", StyleValue::Number(14.0)),
            ("paddingRight", StyleValue::Number(14.0)),
            ("paddingTop", StyleValue::Number(14.0)),
            ("gap", StyleValue::Number(12.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ChatIds::PAGE,
        child: ChatIds::SCROLL,
        before: None,
    })
    .unwrap();

    // Welcome bubble (body text is default MaskText)
    create_view(
        &mut core,
        ChatIds::WELCOME_CARD,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(292.0)),
            ("height", StyleValue::Number(74.0)),
            ("backgroundColor", StyleValue::Str("#182030FF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
            ("gap", StyleValue::Number(6.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::WELCOME_BADGE,
        ChatIds::WELCOME_BADGE_RAW,
        ChatIds::WELCOME_CARD,
        "Agent",
        &[
            ("width", StyleValue::Number(56.0)),
            ("height", StyleValue::Number(16.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_text(
        &mut core,
        ChatIds::WELCOME_BODY,
        ChatIds::WELCOME_BODY_RAW,
        ChatIds::WELCOME_CARD,
        "Hi Alice, your private workspace token is active.",
        &[
            ("width", StyleValue::Number(264.0)),
            ("height", StyleValue::Number(34.0)),
        ],
        None,
    );

    // Sensitive MaskSubtree card (inner children and fine tap coords stripped!)
    create_view(
        &mut core,
        ChatIds::VAULT_CARD,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(362.0)),
            ("height", StyleValue::Number(68.0)),
            ("backgroundColor", StyleValue::Str("#1E1B2EFF")),
            ("borderRadius", StyleValue::Number(14.0)),
            ("borderWidth", StyleValue::Number(1.0)),
            ("borderColor", StyleValue::Str("#4C3F78FF")),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
        ],
        Some("nsh-replay:mask-subtree"),
    );
    create_text(
        &mut core,
        ChatIds::VAULT_INNER_SECRET,
        ChatIds::VAULT_INNER_SECRET_RAW,
        ChatIds::VAULT_CARD,
        &format!("Bearer {SECRET_DRAFT_CANARY}"),
        &[
            ("width", StyleValue::Number(320.0)),
            ("height", StyleValue::Number(24.0)),
        ],
        None,
    );

    // Bottom composer bar (Input + Send button)
    create_view(
        &mut core,
        ChatIds::COMPOSER_BAR,
        ChatIds::PAGE,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(64.0)),
            ("backgroundColor", StyleValue::Str("#131823FF")),
            ("flexDirection", StyleValue::Str("row")),
            ("alignItems", StyleValue::Str("center")),
            ("paddingLeft", StyleValue::Number(14.0)),
            ("paddingRight", StyleValue::Number(14.0)),
            ("gap", StyleValue::Number(10.0)),
            ("borderTopWidth", StyleValue::Number(1.0)),
            ("borderTopColor", StyleValue::Str("#242C3DFF")),
        ],
        None,
    );
    core.apply(CoreOp::Create {
        id: ChatIds::INPUT_BOX,
        tag: Tag::Input,
    })
    .unwrap();
    apply_style(
        &mut core,
        ChatIds::INPUT_BOX,
        &[
            ("width", StyleValue::Number(282.0)),
            ("height", StyleValue::Number(40.0)),
            ("backgroundColor", StyleValue::Str("#1B2232FF")),
            ("borderRadius", StyleValue::Number(20.0)),
        ],
    );
    core.apply(CoreOp::SetProp {
        id: ChatIds::INPUT_BOX,
        prop: Prop::Placeholder("Type private message...".to_string()),
    })
    .unwrap();
    core.apply(CoreOp::Insert {
        parent: ChatIds::COMPOSER_BAR,
        child: ChatIds::INPUT_BOX,
        before: None,
    })
    .unwrap();

    create_view(
        &mut core,
        ChatIds::SEND_BTN,
        ChatIds::COMPOSER_BAR,
        &[
            ("width", StyleValue::Number(70.0)),
            ("height", StyleValue::Number(40.0)),
            ("backgroundColor", StyleValue::Str("#2563EBFF")),
            ("borderRadius", StyleValue::Number(20.0)),
            ("alignItems", StyleValue::Str("center")),
            ("justifyContent", StyleValue::Str("center")),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::SEND_BTN_TXT,
        ChatIds::SEND_BTN_RAW,
        ChatIds::SEND_BTN,
        "发送",
        &[
            ("width", StyleValue::Number(36.0)),
            ("height", StyleValue::Number(20.0)),
        ],
        Some("nsh-replay:safe-static"),
    );

    // Commit Batch #1 (Initial Mount)
    let b1 = sink
        .submit_observed(core.commit().expect("initial chat mount"))
        .unwrap();
    clock.advance_ms(14);
    recorder.record_applied(&[b1]);

    // -------------------------------------------------------------------------
    // t = 0.70s: User moves pointer across screen -> into MaskSubtree vault card
    //            (continuous Move samples inside MaskSubtree are dropped; Tap snaps to center)
    // -------------------------------------------------------------------------
    for (dt_ms, px, py) in [
        (420, 72.0, 132.0),
        (465, 90.0, 152.0),
        (515, 106.0, 174.0),
        // Inside VAULT_CARD MaskSubtree: must be silently dropped (zero fine coord leak!)
        (570, 118.4, 212.9),
        (625, 136.7, 224.3),
    ] {
        clock.set_us(dt_ms * 1_000);
        recorder.record_pointer(px, py, PointerPhase::Move, None);
    }
    clock.set_us(700_000);
    recorder.record_tap(118.4, 212.9, Some(ChatIds::VAULT_INNER_SECRET));

    // -------------------------------------------------------------------------
    // t = 1.00s: User glides pointer down to input -> Keyboard opens (inset bottom = 302 pt)
    //            User types private message containing SECRET_DRAFT_CANARY (zero plaintext!)
    // -------------------------------------------------------------------------
    for (dt_ms, px, py) in [
        (820, 168.0, 420.0),
        (865, 162.0, 540.0),
        (915, 156.0, 665.0),
        (960, 153.0, 742.0),
    ] {
        clock.set_us(dt_ms * 1_000);
        recorder.record_pointer(px, py, PointerPhase::Move, None);
    }
    clock.set_us(1_000_000);
    recorder.record_tap(152.0, 774.0, Some(ChatIds::INPUT_BOX));
    clock.set_us(1_120_000);
    recorder.record_viewport(390.0, 844.0, [47.0, 0.0, 302.0, 0.0]);

    // Adjust scroll viewport height above keyboard
    apply_style(
        &mut core,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(387.0)),
            ("overflow", StyleValue::Str("hidden")),
            ("flexDirection", StyleValue::Str("column")),
            ("paddingLeft", StyleValue::Number(14.0)),
            ("paddingRight", StyleValue::Number(14.0)),
            ("paddingTop", StyleValue::Number(14.0)),
            ("gap", StyleValue::Number(12.0)),
        ],
    );
    let b_kb = sink.submit_observed(core.commit().expect("keyboard resize")).unwrap();
    clock.advance_ms(11);
    recorder.record_applied(&[b_kb]);

    // IME composing -> committed draft with canary secret (recorder keeps only len + composing!)
    clock.set_us(1_320_000);
    if let Some(bi1) = recorder.record_input_state(ChatIds::INPUT_BOX, "帮我分析", true, false) {
        clock.advance_ms(8);
        recorder.record_applied(&[bi1]);
    }
    clock.set_us(1_520_000);
    core.apply(CoreOp::SetProp {
        id: ChatIds::INPUT_BOX,
        prop: Prop::Value(format!("分析今天订单 {SECRET_DRAFT_CANARY}")),
    })
    .unwrap();
    let b_type = sink.submit_observed(core.commit().expect("input value commit")).unwrap();
    clock.advance_ms(9);
    recorder.record_applied(&[b_type]);

    // -------------------------------------------------------------------------
    // t = 1.80s: Glide to Send -> Request #1 starts; user message #1 + Agent #1 placeholder
    // -------------------------------------------------------------------------
    for (dt_ms, px, py) in [
        (1_640, 210.0, 518.0),
        (1_690, 268.0, 516.0),
        (1_745, 316.0, 514.0),
    ] {
        clock.set_us(dt_ms * 1_000);
        recorder.record_pointer(px, py, PointerPhase::Move, None);
    }
    clock.set_us(1_800_000);
    recorder.record_tap(341.0, 514.0, Some(ChatIds::SEND_BTN));
    recorder.record_mark(MarkNamespace::Chat, MarkCode::Send, Some(1));
    recorder.record_mark(MarkNamespace::Agent, MarkCode::RequestStart, Some(1));

    // Clear input and append message #1 + Agent #1 thinking card + ephemeral toast
    core.apply(CoreOp::SetProp {
        id: ChatIds::INPUT_BOX,
        prop: Prop::Value(String::new()),
    })
    .unwrap();
    create_view(
        &mut core,
        ChatIds::MSG1_USER,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(240.0)),
            ("height", StyleValue::Number(56.0)),
            ("alignSelf", StyleValue::Str("flex-end")),
            ("backgroundColor", StyleValue::Str("#2563EBFF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::MSG1_USER_TXT,
        ChatIds::MSG1_USER_RAW,
        ChatIds::MSG1_USER,
        &format!("分析今天订单 {SECRET_DRAFT_CANARY}"),
        &[
            ("width", StyleValue::Number(216.0)),
            ("height", StyleValue::Number(36.0)),
        ],
        None,
    );
    create_view(
        &mut core,
        ChatIds::MSG1_AGENT,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(306.0)),
            ("height", StyleValue::Number(76.0)),
            ("backgroundColor", StyleValue::Str("#182030FF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
            ("gap", StyleValue::Number(6.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::MSG1_AGENT_BADGE,
        ChatIds::MSG1_AGENT_BADGE_RAW,
        ChatIds::MSG1_AGENT,
        "Agent #1 · Streaming",
        &[
            ("width", StyleValue::Number(160.0)),
            ("height", StyleValue::Number(16.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_text(
        &mut core,
        ChatIds::MSG1_AGENT_TXT,
        ChatIds::MSG1_AGENT_RAW,
        ChatIds::MSG1_AGENT,
        "Querying internal order database...",
        &[
            ("width", StyleValue::Number(280.0)),
            ("height", StyleValue::Number(36.0)),
        ],
        None,
    );

    // Ephemeral toast (will be deleted later to exercise A02 reverse seek!)
    create_view(
        &mut core,
        ChatIds::TOAST_BANNER,
        ChatIds::PAGE,
        &[
            ("position", StyleValue::Str("absolute")),
            ("left", StyleValue::Number(125.0)),
            ("top", StyleValue::Number(112.0)),
            ("width", StyleValue::Number(140.0)),
            ("height", StyleValue::Number(28.0)),
            ("backgroundColor", StyleValue::Str("#1D4ED8E6")),
            ("borderRadius", StyleValue::Number(14.0)),
            ("alignItems", StyleValue::Str("center")),
            ("justifyContent", StyleValue::Str("center")),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::TOAST_TXT,
        ChatIds::TOAST_RAW,
        ChatIds::TOAST_BANNER,
        "Sending...",
        &[
            ("width", StyleValue::Number(80.0)),
            ("height", StyleValue::Number(16.0)),
        ],
        Some("nsh-replay:safe-static"),
    );

    let b_m1 = sink.submit_observed(core.commit().expect("msg1 commit")).unwrap();
    clock.advance_ms(14);
    recorder.record_applied(&[b_m1]);

    // -------------------------------------------------------------------------
    // t = 2.50s: User sends Request #2 while Request #1 is STILL in flight (Concurrent A01!)
    // -------------------------------------------------------------------------
    clock.set_us(2_500_000);
    recorder.record_tap(341.0, 514.0, Some(ChatIds::SEND_BTN));
    recorder.record_mark(MarkNamespace::Chat, MarkCode::Send, Some(2));
    recorder.record_mark(MarkNamespace::Agent, MarkCode::RequestStart, Some(2));

    create_view(
        &mut core,
        ChatIds::MSG2_USER,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(220.0)),
            ("height", StyleValue::Number(52.0)),
            ("alignSelf", StyleValue::Str("flex-end")),
            ("backgroundColor", StyleValue::Str("#2563EBFF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::MSG2_USER_TXT,
        ChatIds::MSG2_USER_RAW,
        ChatIds::MSG2_USER,
        "顺便给我查下实时汇率",
        &[
            ("width", StyleValue::Number(196.0)),
            ("height", StyleValue::Number(30.0)),
        ],
        None,
    );
    create_view(
        &mut core,
        ChatIds::MSG2_AGENT,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(306.0)),
            ("height", StyleValue::Number(76.0)),
            ("backgroundColor", StyleValue::Str("#172538FF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
            ("gap", StyleValue::Number(6.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::MSG2_AGENT_BADGE,
        ChatIds::MSG2_AGENT_BADGE_RAW,
        ChatIds::MSG2_AGENT,
        "Agent #2 · Thinking...",
        &[
            ("width", StyleValue::Number(170.0)),
            ("height", StyleValue::Number(16.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_text(
        &mut core,
        ChatIds::MSG2_AGENT_TXT,
        ChatIds::MSG2_AGENT_RAW,
        ChatIds::MSG2_AGENT,
        "Fetching FX rate...",
        &[
            ("width", StyleValue::Number(280.0)),
            ("height", StyleValue::Number(36.0)),
        ],
        None,
    );

    let b_m2 = sink.submit_observed(core.commit().expect("msg2 commit")).unwrap();
    clock.advance_ms(13);
    recorder.record_applied(&[b_m2]);

    // -------------------------------------------------------------------------
    // t = 3.20s: Request #2 returns FIRST! (Out-of-order concurrent completion)
    // -------------------------------------------------------------------------
    clock.set_us(3_200_000);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::FirstOutput, Some(2));
    core.apply(CoreOp::SetText {
        id: ChatIds::MSG2_AGENT_BADGE_RAW,
        text: "Agent #2 · Done (returned first)".to_string(),
    })
    .unwrap();
    core.apply(CoreOp::SetText {
        id: ChatIds::MSG2_AGENT_RAW,
        text: "USD/CNY live rate is 7.1942 (private quote ref #8821)".to_string(),
    })
    .unwrap();
    let b_r2 = sink.submit_observed(core.commit().expect("req2 reply")).unwrap();
    clock.advance_ms(12);
    recorder.record_applied(&[b_r2]);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::Finish, Some(2));

    // -------------------------------------------------------------------------
    // t = 4.30s: Request #1 returns with a rich reply card that lays out BELOW the
    //            keyboard-shrunk scroll viewport (OFFSCREEN!). Auto-scroll did NOT fire!
    // -------------------------------------------------------------------------
    clock.set_us(4_300_000);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::FirstOutput, Some(1));
    core.apply(CoreOp::SetText {
        id: ChatIds::MSG1_AGENT_BADGE_RAW,
        text: "Agent #1 · Done".to_string(),
    })
    .unwrap();
    core.apply(CoreOp::SetText {
        id: ChatIds::MSG1_AGENT_RAW,
        text: "Found 14 orders totaling $18,420. Detailed summary attached below.".to_string(),
    })
    .unwrap();

    // Rich detail card appended at bottom of Scroll (y > scroll viewport height => OFFSCREEN!)
    create_view(
        &mut core,
        ChatIds::MSG1_DETAIL_CARD,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(336.0)),
            ("height", StyleValue::Number(132.0)),
            ("backgroundColor", StyleValue::Str("#152A26FF")),
            ("borderRadius", StyleValue::Number(16.0)),
            ("borderWidth", StyleValue::Number(1.0)),
            ("borderColor", StyleValue::Str("#22C55E80")),
            ("paddingLeft", StyleValue::Number(12.0)),
            ("paddingTop", StyleValue::Number(10.0)),
            ("gap", StyleValue::Number(8.0)),
        ],
        None,
    );
    create_text(
        &mut core,
        ChatIds::MSG1_DETAIL_BADGE,
        ChatIds::MSG1_DETAIL_BADGE_RAW,
        ChatIds::MSG1_DETAIL_CARD,
        "Agent #1 · Offscreen Reply",
        &[
            ("width", StyleValue::Number(200.0)),
            ("height", StyleValue::Number(18.0)),
        ],
        Some("nsh-replay:safe-static"),
    );
    create_text(
        &mut core,
        ChatIds::MSG1_DETAIL_TXT,
        ChatIds::MSG1_DETAIL_RAW,
        ChatIds::MSG1_DETAIL_CARD,
        &format!("Report signed for user {SECRET_DRAFT_CANARY} with 14 line items."),
        &[
            ("width", StyleValue::Number(308.0)),
            ("height", StyleValue::Number(34.0)),
        ],
        None,
    );
    // Image placeholder inside card (verifies URL/image redaction)
    core.apply(CoreOp::Create {
        id: ChatIds::MSG1_IMG,
        tag: Tag::Image,
    })
    .unwrap();
    apply_style(
        &mut core,
        ChatIds::MSG1_IMG,
        &[
            ("width", StyleValue::Number(308.0)),
            ("height", StyleValue::Number(46.0)),
            ("backgroundColor", StyleValue::Str("#1F2937FF")),
            ("borderRadius", StyleValue::Number(10.0)),
        ],
    );
    core.apply(CoreOp::Insert {
        parent: ChatIds::MSG1_DETAIL_CARD,
        child: ChatIds::MSG1_IMG,
        before: None,
    })
    .unwrap();

    let b_r1 = sink.submit_observed(core.commit().expect("req1 offscreen reply")).unwrap();
    clock.advance_ms(14);
    recorder.record_applied(&[b_r1]);
    recorder.record_mark(MarkNamespace::Agent, MarkCode::Finish, Some(1));

    // -------------------------------------------------------------------------
    // t = 5.10s: User thinks "UI didn't respond" because new card is hidden below keyboard!
    //            User glides up to "标记问题" -> QA Bookmark (default playback stop point!)
    // -------------------------------------------------------------------------
    for (dt_ms, px, py) in [
        (4_840, 260.0, 340.0),
        (4_895, 286.0, 248.0),
        (4_955, 308.0, 162.0),
        (5_020, 324.0, 98.0),
    ] {
        clock.set_us(dt_ms * 1_000);
        recorder.record_pointer(px, py, PointerPhase::Move, None);
    }
    clock.set_us(5_100_000);
    recorder.record_tap(332.0, 74.0, Some(ChatIds::BOOKMARK_BTN));
    recorder.record_mark(MarkNamespace::Qa, MarkCode::Bookmark, Some(1));

    // -------------------------------------------------------------------------
    // t = 6.00s: User dismisses keyboard and performs inertial scroll to reveal offscreen reply
    // -------------------------------------------------------------------------
    clock.set_us(6_000_000);
    recorder.record_viewport(390.0, 844.0, [47.0, 0.0, 34.0, 0.0]);
    apply_style(
        &mut core,
        ChatIds::SCROLL,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(655.0)),
            ("overflow", StyleValue::Str("hidden")),
            ("flexDirection", StyleValue::Str("column")),
            ("paddingLeft", StyleValue::Number(14.0)),
            ("paddingRight", StyleValue::Number(14.0)),
            ("paddingTop", StyleValue::Number(14.0)),
            ("gap", StyleValue::Number(12.0)),
        ],
    );
    let b_kb_down = sink.submit_observed(core.commit().expect("keyboard dismiss")).unwrap();
    clock.advance_ms(12);
    recorder.record_applied(&[b_kb_down]);

    // Inertial scroll (absolute offsets; intermediate steps <= 30 Hz + final settled offset)
    // paired with upward finger swipe trail samples outside MaskSubtree
    for (dt_ms, offset_y, is_final, py) in [
        (6_200, 48.0, false, 620.0),
        (6_240, 112.0, false, 540.0),
        (6_285, 176.0, false, 456.0),
        (6_340, 224.0, false, 386.0),
        (6_420, 248.0, true, 342.0),
    ] {
        clock.set_us(dt_ms * 1_000);
        recorder.record_pointer(208.0, py, PointerPhase::Scroll, Some(ChatIds::SCROLL));
        recorder.record_scroll(ChatIds::SCROLL, 0.0, offset_y, is_final);
    }

    // -------------------------------------------------------------------------
    // t = 7.40s: Ephemeral toast banner removed & deleted (verifies A02 reverse seek)
    // -------------------------------------------------------------------------
    clock.set_us(7_400_000);
    core.apply(CoreOp::Remove {
        parent: ChatIds::PAGE,
        child: ChatIds::TOAST_BANNER,
    })
    .unwrap();
    core.apply(CoreOp::Release {
        id: ChatIds::TOAST_TXT,
    })
    .unwrap();
    core.apply(CoreOp::Release {
        id: ChatIds::TOAST_BANNER,
    })
    .unwrap();
    let b_del = sink.submit_observed(core.commit().expect("toast delete")).unwrap();
    clock.advance_ms(11);
    recorder.record_applied(&[b_del]);

    if include_unapplied_and_gap {
        // ---------------------------------------------------------------------
        // t = 8.60s: Demonstrate "Engine Committed, Platform NOT YET Applied" state
        // ---------------------------------------------------------------------
        clock.set_us(8_600_000);
        create_view(
            &mut core,
            ChatIds::UNAPPLIED_CARD,
            ChatIds::SCROLL,
            &[
                ("width", StyleValue::Number(320.0)),
                ("height", StyleValue::Number(52.0)),
                ("backgroundColor", StyleValue::Str("#3B2B14FF")),
                ("borderRadius", StyleValue::Number(14.0)),
                ("borderWidth", StyleValue::Number(1.0)),
                ("borderColor", StyleValue::Str("#F59E0B99")),
                ("paddingLeft", StyleValue::Number(12.0)),
                ("paddingTop", StyleValue::Number(14.0)),
            ],
            None,
        );
        create_text(
            &mut core,
            ChatIds::UNAPPLIED_TXT,
            ChatIds::UNAPPLIED_RAW,
            ChatIds::UNAPPLIED_CARD,
            "Pending Commit (Unapplied)",
            &[
                ("width", StyleValue::Number(220.0)),
                ("height", StyleValue::Number(20.0)),
            ],
            Some("nsh-replay:safe-static"),
        );
        // Intentionally DO NOT call recorder.record_applied(&[b_unapplied])!
        let _b_unapplied = sink
            .submit_observed(core.commit().expect("unapplied commit"))
            .unwrap();

        // ---------------------------------------------------------------------
        // t = 9.80s: Controlled Evidence Gap (overflow backpressure demonstration)
        //            Recorder halts further delta application; player greys out gap.
        // ---------------------------------------------------------------------
        clock.set_us(9_800_000);
        recorder.record_gap(GapCode::Overflow, 18);
        clock.set_us(10_600_000);
        recorder.record_mark(MarkNamespace::System, MarkCode::Error, None);
    }

    let trace = recorder.finish().expect("finish recording");
    validate_trace_file(&trace, ImportLimits::default()).expect("demo trace passes v2 validation");

    // Verify canary secret never leaked!
    let json = serde_json::to_string(&trace).expect("serialize");
    assert!(
        !json.contains(SECRET_DRAFT_CANARY),
        "FATAL: secret canary leaked into demo trace!"
    );

    trace
}

fn benchmark_and_export_zst(label: &str, trace: &TraceFileV2, zst_path: &Path) {
    let pretty_json = serde_json::to_vec_pretty(trace).expect("pretty json");
    let compact_json = serde_json::to_vec(trace).expect("compact json");

    let t0 = Instant::now();
    let json_zst = encode_nshrec_zst_with_encoding(trace, ContainerEncoding::Json, DEFAULT_ZSTD_LEVEL)
        .expect("encode json+zst");
    let json_zst_enc_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let (decoded_json_zst, _, _) =
        decode_nshrec_zst(&json_zst, ImportLimits::default()).expect("decode json+zst");
    let json_zst_dec_ms = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(decoded_json_zst.events.len(), trace.events.len());

    let t2 = Instant::now();
    let mp_zst = encode_nshrec_zst_with_encoding(
        trace,
        ContainerEncoding::MessagePack,
        DEFAULT_ZSTD_LEVEL,
    )
    .expect("encode msgpack+zst");
    let mp_zst_enc_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let (decoded_mp_zst, _, _) =
        decode_nshrec_zst(&mp_zst, ImportLimits::default()).expect("decode msgpack+zst");
    let mp_zst_dec_ms = t3.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(decoded_mp_zst.events.len(), trace.events.len());

    SessionRecorder::export_zst_atomic(trace, zst_path).expect("atomic export .nshrec.zst");

    let pretty_len = pretty_json.len();
    let compact_len = compact_json.len();
    let json_zst_len = json_zst.len();
    let mp_zst_len = mp_zst.len();
    let ratio_vs_pretty = pretty_len as f64 / json_zst_len as f64;
    let savings_vs_pretty = (1.0 - (json_zst_len as f64 / pretty_len as f64)) * 100.0;
    let ratio_vs_compact = compact_len as f64 / json_zst_len as f64;
    let mp_ratio_vs_pretty = pretty_len as f64 / mp_zst_len as f64;

    println!(
        "[Benchmark: {label}] events={} | Pretty JSON={} B | Compact JSON={} B | JSON+Zstd (.nshrec.zst)={} B ({ratio_vs_pretty:.2}x / -{savings_vs_pretty:.1}% vs pretty, {ratio_vs_compact:.2}x vs compact, enc={json_zst_enc_ms:.2}ms dec={json_zst_dec_ms:.2}ms) | MsgPack+Zstd={} B ({mp_ratio_vs_pretty:.2}x vs pretty, enc={mp_zst_enc_ms:.2}ms dec={mp_zst_dec_ms:.2}ms) -> {}",
        trace.events.len(),
        pretty_len,
        compact_len,
        json_zst_len,
        mp_zst_len,
        zst_path.display(),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--convert") {
        let input = PathBuf::from(
            args.get(2)
                .expect("Usage: nsh-replay-demo --convert <input.nshrec.json> [output.nshrec.zst]"),
        );
        let output = args.get(3).map(PathBuf::from).unwrap_or_else(|| {
            let s = input.to_string_lossy();
            if let Some(prefix) = s.strip_suffix(".nshrec.json") {
                PathBuf::from(format!("{prefix}.nshrec.zst"))
            } else {
                input.with_extension("nshrec.zst")
            }
        });
        let raw = std::fs::read(&input).expect("read input trace");
        let (trace, _) = validate_trace_bytes(&raw, ImportLimits::default()).expect("valid input trace");
        benchmark_and_export_zst(&input.display().to_string(), &trace, &output);
        return;
    }

    let out_arg = args.get(1).cloned();
    let main_path = out_arg
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("demo.nshrec.json"));
    let main_zst_path = PathBuf::from("demo.nshrec.zst");

    let main_trace = run_chat_scenario(true);
    SessionRecorder::export_atomic(&main_trace, &main_path)
        .expect("atomic export demo.nshrec.json");
    benchmark_and_export_zst("demo", &main_trace, &main_zst_path);

    let clean_path = PathBuf::from("web/src/demo-clean.nshrec.json");
    let clean_trace = run_chat_scenario(false);
    SessionRecorder::export_atomic(&clean_trace, &clean_path)
        .expect("atomic export demo-clean.nshrec.json");

    let real_macos_json = PathBuf::from("real-macos-demo.nshrec.json");
    let real_macos_zst = PathBuf::from("real-macos-demo.nshrec.zst");
    if real_macos_json.exists() {
        let raw = std::fs::read(&real_macos_json).expect("read real-macos-demo.nshrec.json");
        let (real_trace, _) =
            validate_trace_bytes(&raw, ImportLimits::default()).expect("valid real macos trace");
        benchmark_and_export_zst("real-macos-demo", &real_trace, &real_macos_zst);
    }

    println!(
        "Exported main trace: {} ({} events, {} committed batches, {} applied, gaps={}, status={:?})",
        main_path.display(),
        main_trace.events.len(),
        main_trace.integrity.committed_batches,
        main_trace.integrity.applied_batches,
        main_trace.integrity.gap_count,
        main_trace.integrity.status,
    );
    println!(
        "Exported clean trace: {} ({} events, {} committed batches, {} applied, status={:?})",
        clean_path.display(),
        clean_trace.events.len(),
        clean_trace.integrity.committed_batches,
        clean_trace.integrity.applied_batches,
        clean_trace.integrity.status,
    );
}
