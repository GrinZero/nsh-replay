use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use nsh_core::{
    ApproxTextEngine, Core, MountBatch, Op as CoreOp, Points, Prop, ROOT_ID, Style, StylePatch,
    StyleValue, Tag, geometry::Size,
};
use nsh_replay_protocol::{
    ContainerEncoding, DEFAULT_ZSTD_LEVEL, EventPayload, ImportLimits, MarkCode, MarkNamespace,
    PointerPhase, PrivacyPolicy, decode_nshrec_zst,
    encode_nshrec_zst_with_encoding, validate_trace_file,
};
use nsh_replay_recorder::{
    ManualClock, NoopMountSink, ObservingMountSink, RecorderConfig, SessionRecorder,
};

const BENCH_SECRET_CANARY: &str = "CANARY_BENCH_SECRET_TOKEN_77419";

// =============================================================================
// Exact Rust Heap Tracking Allocator (measures live heap bytes & peak bytes)
// =============================================================================
struct TrackingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_alloc(size: usize) {
    let curr = LIVE_BYTES.fetch_add(size, Ordering::Relaxed) + size;
    let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
    while curr > peak {
        match PEAK_BYTES.compare_exchange_weak(peak, curr, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => peak = actual,
        }
    }
}

#[inline]
fn record_dealloc(size: usize) {
    LIVE_BYTES.fetch_sub(size, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_dealloc(layout.size());
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                record_alloc(new_size - layout.size());
            } else {
                record_dealloc(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL_ALLOC: TrackingAllocator = TrackingAllocator;

fn live_heap_bytes() -> usize {
    LIVE_BYTES.load(Ordering::SeqCst)
}

fn peak_heap_bytes() -> usize {
    PEAK_BYTES.load(Ordering::SeqCst)
}

fn reset_heap_peak() -> usize {
    let curr = live_heap_bytes();
    PEAK_BYTES.store(curr, Ordering::SeqCst);
    curr
}

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn kib(bytes: usize) -> f64 {
    bytes as f64 / 1024.0
}

fn percentile_us(sorted_us: &[f64], p: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * p).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)]
}

fn size_pt(w: f32, h: f32) -> Size<Points> {
    Size {
        width: Points(w),
        height: Points(h),
    }
}

fn make_style(props: &[(&str, StyleValue<'_>)]) -> Box<Style> {
    let mut style = Style::default();
    for (k, v) in props {
        style
            .set(k, *v)
            .unwrap_or_else(|e| panic!("invalid style {k}: {e:?}"));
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

fn bench_privacy_policy() -> PrivacyPolicy {
    PrivacyPolicy::default()
        .with_safe_static_label("Super-LOOI")
        .with_safe_static_label("Online")
        .with_safe_static_label("Agent · Streaming")
        .with_safe_static_label("Agent · Done")
        .with_safe_static_label("Send")
}

// =============================================================================
// Helper: Build a realistic chat UI tree in real nsh_core::Core
// =============================================================================
const PAGE_ID: u32 = 10;
const HEADER_ID: u32 = 11;
const HEADER_TITLE_ID: u32 = 12;
const HEADER_TITLE_RAW: u32 = 13;
const SCROLL_ID: u32 = 20;
const VAULT_ID: u32 = 21;
const VAULT_SECRET_ID: u32 = 22;
const VAULT_SECRET_RAW: u32 = 23;
const COMPOSER_ID: u32 = 30;
const INPUT_ID: u32 = 31;
const SEND_BTN_ID: u32 = 32;
const SEND_TXT_ID: u32 = 33;
const SEND_TXT_RAW: u32 = 34;

struct ChatCoreHarness {
    core: Core<ApproxTextEngine>,
    active_messages: std::collections::VecDeque<MsgNodes>,
    next_id: u32,
    max_active_msgs: usize,
}

#[derive(Clone, Copy)]
struct MsgNodes {
    card: u32,
    badge: u32,
    badge_raw: u32,
    body: u32,
    body_raw: u32,
}

impl ChatCoreHarness {
    fn new(initial_msgs: usize, max_active_msgs: usize) -> (Self, MountBatch) {
        let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 844.0));
        core.set_tree_order_tracking(true);

        create_view(
            &mut core,
            PAGE_ID,
            ROOT_ID,
            &[
                ("width", StyleValue::Number(390.0)),
                ("height", StyleValue::Number(844.0)),
                ("backgroundColor", StyleValue::Str("#0B0E14FF")),
                ("flexDirection", StyleValue::Str("column")),
            ],
            None,
        );
        create_view(
            &mut core,
            HEADER_ID,
            PAGE_ID,
            &[
                ("width", StyleValue::Number(390.0)),
                ("height", StyleValue::Number(54.0)),
                ("backgroundColor", StyleValue::Str("#131823FF")),
            ],
            None,
        );
        create_text(
            &mut core,
            HEADER_TITLE_ID,
            HEADER_TITLE_RAW,
            HEADER_ID,
            "Super-LOOI",
            &[
                ("width", StyleValue::Number(120.0)),
                ("height", StyleValue::Number(24.0)),
            ],
            Some("nsh-replay:safe-static"),
        );

        core.apply(CoreOp::Create {
            id: SCROLL_ID,
            tag: Tag::Scroll,
        })
        .unwrap();
        apply_style(
            &mut core,
            SCROLL_ID,
            &[
                ("width", StyleValue::Number(390.0)),
                ("height", StyleValue::Number(720.0)),
                ("overflow", StyleValue::Str("hidden")),
                ("flexDirection", StyleValue::Str("column")),
                ("gap", StyleValue::Number(8.0)),
            ],
        );
        core.apply(CoreOp::Insert {
            parent: PAGE_ID,
            child: SCROLL_ID,
            before: None,
        })
        .unwrap();

        // MaskSubtree sensitive card (must stay redacted on every batch!)
        create_view(
            &mut core,
            VAULT_ID,
            SCROLL_ID,
            &[
                ("width", StyleValue::Number(360.0)),
                ("height", StyleValue::Number(64.0)),
                ("backgroundColor", StyleValue::Str("#1E1B2EFF")),
                ("borderRadius", StyleValue::Number(12.0)),
            ],
            Some("nsh-replay:mask-subtree"),
        );
        create_text(
            &mut core,
            VAULT_SECRET_ID,
            VAULT_SECRET_RAW,
            VAULT_ID,
            &format!("SecretVault {BENCH_SECRET_CANARY}"),
            &[
                ("width", StyleValue::Number(320.0)),
                ("height", StyleValue::Number(24.0)),
            ],
            None,
        );

        create_view(
            &mut core,
            COMPOSER_ID,
            PAGE_ID,
            &[
                ("width", StyleValue::Number(390.0)),
                ("height", StyleValue::Number(64.0)),
                ("backgroundColor", StyleValue::Str("#131823FF")),
                ("flexDirection", StyleValue::Str("row")),
            ],
            None,
        );
        core.apply(CoreOp::Create {
            id: INPUT_ID,
            tag: Tag::Input,
        })
        .unwrap();
        apply_style(
            &mut core,
            INPUT_ID,
            &[
                ("width", StyleValue::Number(280.0)),
                ("height", StyleValue::Number(40.0)),
                ("backgroundColor", StyleValue::Str("#1B2232FF")),
            ],
        );
        core.apply(CoreOp::Insert {
            parent: COMPOSER_ID,
            child: INPUT_ID,
            before: None,
        })
        .unwrap();
        create_view(
            &mut core,
            SEND_BTN_ID,
            COMPOSER_ID,
            &[
                ("width", StyleValue::Number(72.0)),
                ("height", StyleValue::Number(40.0)),
                ("backgroundColor", StyleValue::Str("#2563EBFF")),
                ("borderRadius", StyleValue::Number(20.0)),
            ],
            None,
        );
        create_text(
            &mut core,
            SEND_TXT_ID,
            SEND_TXT_RAW,
            SEND_BTN_ID,
            "Send",
            &[
                ("width", StyleValue::Number(40.0)),
                ("height", StyleValue::Number(20.0)),
            ],
            Some("nsh-replay:safe-static"),
        );

        let mut harness = Self {
            core,
            active_messages: std::collections::VecDeque::new(),
            next_id: 1_000,
            max_active_msgs,
        };
        for i in 0..initial_msgs {
            harness.append_message_ops(i);
        }
        let init_batch = harness.core.commit().expect("initial commit");
        (harness, init_batch)
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn append_message_ops(&mut self, seq_idx: usize) {
        let card = self.alloc_id();
        let badge = self.alloc_id();
        let badge_raw = self.alloc_id();
        let body = self.alloc_id();
        let body_raw = self.alloc_id();

        // Keep active streaming bubbles visible at the top of SCROLL (right after VAULT_ID)
        // while still maintaining a deep 100+ node tree in Core.
        let before_id = self.active_messages.front().map(|m| m.card);
        self.core
            .apply(CoreOp::Create {
                id: card,
                tag: Tag::View,
            })
            .unwrap();
        apply_style(
            &mut self.core,
            card,
            &[
                ("width", StyleValue::Number(320.0)),
                ("height", StyleValue::Number(68.0)),
                ("backgroundColor", StyleValue::Str("#182030FF")),
                ("borderRadius", StyleValue::Number(14.0)),
                ("paddingLeft", StyleValue::Number(12.0)),
                ("paddingTop", StyleValue::Number(8.0)),
            ],
        );
        self.core
            .apply(CoreOp::Insert {
                parent: SCROLL_ID,
                child: card,
                before: before_id,
            })
            .unwrap();
        create_text(
            &mut self.core,
            badge,
            badge_raw,
            card,
            "Agent · Streaming",
            &[
                ("width", StyleValue::Number(150.0)),
                ("height", StyleValue::Number(16.0)),
            ],
            Some("nsh-replay:safe-static"),
        );
        create_text(
            &mut self.core,
            body,
            body_raw,
            card,
            &format!("Streaming message #{seq_idx} private payload {BENCH_SECRET_CANARY}"),
            &[
                ("width", StyleValue::Number(292.0)),
                ("height", StyleValue::Number(34.0)),
            ],
            None,
        );

        self.active_messages.push_front(MsgNodes {
            card,
            badge,
            badge_raw,
            body,
            body_raw,
        });

        while self.active_messages.len() > self.max_active_msgs {
            if let Some(old) = self.active_messages.pop_back() {
                let _ = self.core.apply(CoreOp::Remove {
                    parent: SCROLL_ID,
                    child: old.card,
                });
                let _ = self.core.apply(CoreOp::Release { id: old.badge_raw });
                let _ = self.core.apply(CoreOp::Release { id: old.badge });
                let _ = self.core.apply(CoreOp::Release { id: old.body_raw });
                let _ = self.core.apply(CoreOp::Release { id: old.body });
                let _ = self.core.apply(CoreOp::Release { id: old.card });
            }
        }
    }

    /// Generates a realistic small streaming batch (typically 5~15 MountItems):
    /// updates streaming text + height + status style on the latest visible message, and
    /// periodically rotates in a new bubble while releasing the oldest.
    fn next_streaming_batch(&mut self, tick: usize) -> MountBatch {
        if tick % 10 == 0 {
            self.append_message_ops(tick);
        } else if let Some(&latest) = self.active_messages.front() {
            let chunk_len = 24 + (tick % 9) * 14;
            let text = format!(
                "Token tick #{tick} len={chunk_len} private {BENCH_SECRET_CANARY} {}",
                "delta ".repeat(1 + (tick % 4))
            );
            self.core
                .apply(CoreOp::SetText {
                    id: latest.body_raw,
                    text,
                })
                .unwrap();
            let h = 64.0 + ((tick % 5) as f32) * 8.0;
            let bg = if tick % 2 == 0 {
                "#182030FF"
            } else {
                "#1B2436FF"
            };
            apply_style(
                &mut self.core,
                latest.card,
                &[
                    ("width", StyleValue::Number(320.0)),
                    ("height", StyleValue::Number(h)),
                    ("backgroundColor", StyleValue::Str(bg)),
                    ("borderRadius", StyleValue::Number(14.0)),
                    ("paddingLeft", StyleValue::Number(12.0)),
                    ("paddingTop", StyleValue::Number(8.0)),
                ],
            );
            if tick % 10 == 9 {
                self.core
                    .apply(CoreOp::SetText {
                        id: latest.badge_raw,
                        text: "Agent · Done".to_string(),
                    })
                    .unwrap();
            }
        }
        self.core
            .commit()
            .unwrap_or_else(|| panic!("streaming commit returned None at tick {tick}"))
    }
}

// =============================================================================
// Bench 1A: Hot-path regular streaming small batches (5~15 ops/batch, 2,000 batches)
// =============================================================================
fn run_hot_path_small_batches() {
    let clock = Arc::new(ManualClock::new(0));
    let mut cfg = RecorderConfig::default();
    cfg.session_id = "bench_hot_small".to_string();
    cfg.privacy_policy = bench_privacy_policy();
    // Large queue so hot-path timing strictly measures translator + enqueue without backpressure stall
    cfg.queue_capacity = 4096;

    let recorder = SessionRecorder::start_with_clock(cfg, clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone());

    // Pre-generate 2,000 realistic small streaming batches (5~15 MountItems/batch)
    // from real nsh_core::Core with ~100 active nodes in the tree.
    let (mut harness, init_batch) = ChatCoreHarness::new(30, 30);
    let _ = sink.submit_observed(init_batch);

    let batch_count = 2_000usize;
    let mut batches = Vec::with_capacity(batch_count);
    for i in 0..batch_count {
        // Keep fixed card height so updates don't cascade-relayout all 30 siblings,
        // yielding realistic 5~15 MountItem streaming batches (text chunks + style + input + badge).
        let latest = *harness.active_messages.front().unwrap();
        let prev = harness.active_messages[1];
        let third = harness.active_messages[2];
        harness
            .core
            .apply(CoreOp::SetText {
                id: latest.body_raw,
                text: format!(
                    "Stream chunk #{i} private {BENCH_SECRET_CANARY} {}",
                    "tok ".repeat(1 + (i % 5))
                ),
            })
            .unwrap();
        let bg = if i % 2 == 0 { "#182030FF" } else { "#1B2436FF" };
        apply_style(
            &mut harness.core,
            latest.card,
            &[
                ("width", StyleValue::Number(320.0)),
                ("height", StyleValue::Number(68.0)),
                ("backgroundColor", StyleValue::Str(bg)),
                ("borderRadius", StyleValue::Number(14.0)),
                ("paddingLeft", StyleValue::Number(12.0)),
                ("paddingTop", StyleValue::Number(8.0)),
            ],
        );
        // Update 2nd bubble + badge + composer input + Send button style -> ~6~12 items/batch
        harness
            .core
            .apply(CoreOp::SetText {
                id: prev.body_raw,
                text: format!("Peer msg #{i} {BENCH_SECRET_CANARY}"),
            })
            .unwrap();
        apply_style(
            &mut harness.core,
            prev.card,
            &[
                ("width", StyleValue::Number(320.0)),
                ("height", StyleValue::Number(68.0)),
                ("backgroundColor", StyleValue::Str(if i % 2 == 0 { "#1A2233FF" } else { "#171F2EFF" })),
                ("borderRadius", StyleValue::Number(14.0)),
                ("paddingLeft", StyleValue::Number(12.0)),
                ("paddingTop", StyleValue::Number(8.0)),
            ],
        );
        if i % 3 == 0 {
            harness
                .core
                .apply(CoreOp::SetText {
                    id: third.body_raw,
                    text: format!("Context line #{i} {BENCH_SECRET_CANARY}"),
                })
                .unwrap();
            apply_style(
                &mut harness.core,
                SEND_BTN_ID,
                &[
                    ("width", StyleValue::Number(72.0)),
                    ("height", StyleValue::Number(40.0)),
                    ("backgroundColor", StyleValue::Str(if i % 6 == 0 { "#2563EBFF" } else { "#1D4ED8FF" })),
                    ("borderRadius", StyleValue::Number(20.0)),
                ],
            );
        }
        harness
            .core
            .apply(CoreOp::SetProp {
                id: INPUT_ID,
                prop: Prop::Value(format!("draft {i} {BENCH_SECRET_CANARY}")),
            })
            .unwrap();
        let b = harness.core.commit().expect("small streaming commit");
        batches.push(b);
    }

    let mut item_counts = Vec::with_capacity(batch_count);
    let mut latencies_us = Vec::with_capacity(batch_count);

    // Warmup 100 iterations not counted? No, measure all 2,000 after 50-batch warmup on separate ids
    for (idx, batch) in batches.into_iter().enumerate() {
        item_counts.push(batch.items.len());
        clock.advance_ms(50);
        let t0 = Instant::now();
        let bid = sink.submit_observed(batch);
        let dt_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        assert!(bid.is_some(), "hot-path small batch unexpectedly dropped at {idx}");
        latencies_us.push(dt_us);
        // Yield periodically so background writer drains cleanly without backpressure
        if idx % 256 == 255 {
            thread::sleep(Duration::from_millis(2));
        }
    }

    let trace = recorder.finish().expect("finish hot-path small");
    assert_eq!(trace.integrity.gap_count, 0, "unexpected gap in small batch bench");

    latencies_us.sort_by(|a, b| a.total_cmp(b));
    let min_item = *item_counts.iter().min().unwrap_or(&0);
    let max_item = *item_counts.iter().max().unwrap_or(&0);
    let avg_item = item_counts.iter().sum::<usize>() as f64 / item_counts.len().max(1) as f64;

    let p50 = percentile_us(&latencies_us, 0.50);
    let p95 = percentile_us(&latencies_us, 0.95);
    let p99 = percentile_us(&latencies_us, 0.99);
    let max = *latencies_us.last().unwrap_or(&0.0);

    println!("=== [1A] Hot-Path Streaming Small Batches (ObservingMountSink) ===");
    println!(
        "batches={} | items/batch: min={} avg={:.1} max={} | gaps={}",
        batch_count, min_item, avg_item, max_item, trace.integrity.gap_count
    );
    println!(
        "latency: p50={:.3} ms ({:.1} us) | p95={:.3} ms ({:.1} us) | p99={:.3} ms ({:.1} us) | max={:.3} ms ({:.1} us) | budget p95 <= 0.500 ms [{}]",
        p50 / 1000.0,
        p50,
        p95 / 1000.0,
        p95,
        p99 / 1000.0,
        p99,
        max / 1000.0,
        max,
        if p95 <= 500.0 { "PASS" } else { "OVER BUDGET" }
    );
}

// =============================================================================
// Bench 1B: Hot-path stress burst (500 nodes mounted in a single MountBatch)
// =============================================================================
fn build_500_node_mount_batch() -> MountBatch {
    // Use a tall non-virtualized View container so all 500 nodes are genuinely materialized
    // into a single MountBatch without viewport culling.
    let mut core = Core::new(ApproxTextEngine, size_pt(390.0, 12_000.0));
    core.set_tree_order_tracking(true);

    create_view(
        &mut core,
        10,
        ROOT_ID,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(12_000.0)),
            ("flexDirection", StyleValue::Str("column")),
            ("backgroundColor", StyleValue::Str("#0B0E14FF")),
        ],
        None,
    );
    create_view(
        &mut core,
        11,
        10,
        &[
            ("width", StyleValue::Number(390.0)),
            ("height", StyleValue::Number(12_000.0)),
            ("flexDirection", StyleValue::Str("column")),
        ],
        None,
    );

    // 166 rows * 3 mounted nodes (Card View + Badge Text + Body Text) + 2 containers = 500 mounted nodes!
    let mut next_id = 100u32;
    for row in 0..166u32 {
        let card = next_id;
        let badge = next_id + 1;
        let badge_raw = next_id + 2;
        let body = next_id + 3;
        let body_raw = next_id + 4;
        next_id += 5;

        let mask_tid = if row % 80 == 0 {
            Some("nsh-replay:mask-subtree")
        } else {
            None
        };
        create_view(
            &mut core,
            card,
            11,
            &[
                ("width", StyleValue::Number(360.0)),
                ("height", StyleValue::Number(48.0)),
                ("backgroundColor", StyleValue::Str("#182030FF")),
                ("borderRadius", StyleValue::Number(10.0)),
            ],
            mask_tid,
        );
        create_text(
            &mut core,
            badge,
            badge_raw,
            card,
            "Agent · Done",
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(16.0)),
            ],
            Some("nsh-replay:safe-static"),
        );
        create_text(
            &mut core,
            body,
            body_raw,
            card,
            &format!("Bulk node row #{row} {BENCH_SECRET_CANARY}"),
            &[
                ("width", StyleValue::Number(240.0)),
                ("height", StyleValue::Number(20.0)),
            ],
            None,
        );
    }

    core.commit().expect("500-node mount commit")
}

fn run_hot_path_500_node_burst() {
    let warmup = 3usize;
    let rounds = 30usize;
    let batches: Vec<MountBatch> = (0..(warmup + rounds))
        .map(|_| build_500_node_mount_batch())
        .collect();
    let sample_items = batches[0].items.len();
    let created_nodes = batches[0]
        .items
        .iter()
        .filter(|it| matches!(it, nsh_core::MountItem::Create { .. }))
        .count();

    let clock = Arc::new(ManualClock::new(0));
    let mut cfg = RecorderConfig::default();
    cfg.session_id = "bench_hot_500_burst".to_string();
    cfg.privacy_policy = bench_privacy_policy();
    cfg.queue_capacity = 512;

    let recorder = SessionRecorder::start_with_clock(cfg, clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone());

    let mut latencies_us = Vec::with_capacity(rounds);
    for (i, batch) in batches.into_iter().enumerate() {
        if i > 0 {
            recorder.begin_new_epoch();
        }
        clock.advance_ms(500);
        let t0 = Instant::now();
        let bid = sink.submit_observed(batch);
        let dt_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        assert!(bid.is_some(), "500-node burst dropped at round {i}");
        if i >= warmup {
            latencies_us.push(dt_us);
        }
        thread::sleep(Duration::from_millis(5));
    }

    let trace = recorder.finish().expect("finish 500-node burst");
    assert_eq!(trace.integrity.gap_count, 0, "unexpected gap in 500-node burst");

    latencies_us.sort_by(|a, b| a.total_cmp(b));
    let p50 = percentile_us(&latencies_us, 0.50);
    let p95 = percentile_us(&latencies_us, 0.95);
    let max = *latencies_us.last().unwrap_or(&0.0);

    println!("\n=== [1B] Hot-Path 500-Node Single-Batch Mount Burst ===");
    println!(
        "rounds={} | created_nodes/batch={} | mount_items/batch={} | gaps={}",
        rounds, created_nodes, sample_items, trace.integrity.gap_count
    );
    println!(
        "latency: p50={:.3} ms ({:.1} us) | p95={:.3} ms ({:.1} us) | max={:.3} ms ({:.1} us)",
        p50 / 1000.0,
        p50,
        p95 / 1000.0,
        p95,
        max / 1000.0,
        max
    );
}

// =============================================================================
// Bench 2: 5-Minute Continuous High-Pressure Session (360s logical sliding window
// -> guarantees >=300s full window + ring-buffer eviction + 16 MiB memory cap)
// =============================================================================
fn run_5min_high_pressure_session() {
    // 1. Construct Core harness first so its constant ~100-node layout tree is part of baseline.
    let (mut harness, init_batch) = ChatCoreHarness::new(28, 28);
    // Warm up allocator / Core
    let _warm = harness.next_streaming_batch(1);
    drop(_warm);

    let baseline_heap = reset_heap_peak();

    let clock = Arc::new(ManualClock::new(0));
    let mut cfg = RecorderConfig::default();
    cfg.session_id = "bench_5min_stress_v2".to_string();
    cfg.title = "5-Minute High-Pressure Release Stress Session".to_string();
    cfg.privacy_policy = bench_privacy_policy();
    // Explicitly assert default production budgets: 5 minutes (300s) & 16 MiB & 512 queue
    assert_eq!(cfg.max_duration_us, 300_000_000);
    assert_eq!(cfg.max_memory_bytes, 16 * 1024 * 1024);
    assert_eq!(cfg.queue_capacity, 512);

    let recorder = SessionRecorder::start_with_clock(cfg, clock.clone());
    let sink = ObservingMountSink::new(NoopMountSink::default(), recorder.clone());

    let wall_start = Instant::now();

    // Initial mount at t = 0
    let b0 = sink.submit_observed(init_batch).expect("init mount");
    clock.advance_ms(8);
    recorder.record_applied(&[b0]);

    // Simulate 360 seconds (6 minutes) of logical time so the 5-minute (300s) ring window
    // reaches full steady state AND actively exercises ring-buffer eviction!
    // Workload per logical second:
    // - 10 streaming Core commits (100 ms cadence) + 10 platform applied confirmations
    // - 30 Hz continuous scroll samples (33.33 ms cadence; final=true at end of each second)
    // - 15 Hz pointer swipe/move trail samples (every 2nd scroll frame)
    // - Periodic taps, input state updates, business marks, and keyboard viewport toggles
    let total_logical_secs = 360u64;
    let mut submitted_commits = 1u64;
    let mut submitted_applied = 1u64;
    let mut submitted_scrolls = 0u64;
    let mut submitted_pointers = 0u64;
    let mut submitted_misc = 0u64;
    let mut tick_counter = 2usize;

    let mut max_steady_heap_delta = 0usize;

    for sec in 0..total_logical_secs {
        let base_us = sec * 1_000_000;
        // 30 frames per logical second (33,333 us step -> 30 Hz scroll)
        for frame in 0..30u64 {
            let t_us = base_us + frame * 33_334;
            clock.set_us(t_us);

            // 10 Hz streaming reply commits (frames 0, 3, 6, ..., 27)
            if frame % 3 == 0 {
                let batch = harness.next_streaming_batch(tick_counter);
                tick_counter += 1;
                if let Some(bid) = sink.submit_observed(batch) {
                    submitted_commits += 1;
                    clock.set_us(t_us + 8_000);
                    recorder.record_applied(&[bid]);
                    submitted_applied += 1;
                }
            }

            // 30 Hz continuous absolute scroll offset
            let scroll_y = ((sec * 30 + frame) % 1800) as f32 * 1.5;
            let is_final = frame == 29;
            clock.set_us(t_us + 10_000);
            recorder.record_scroll(SCROLL_ID, 0.0, scroll_y, is_final);
            submitted_scrolls += 1;

            // 15 Hz pointer trail samples (outside MaskSubtree + occasional inside to verify drop)
            if frame % 2 == 0 {
                let py = if frame == 0 {
                    95.0 // occasionally crosses MaskSubtree region
                } else {
                    260.0 + (frame as f32) * 12.0
                };
                if recorder.record_pointer(200.0, py, PointerPhase::Scroll, Some(SCROLL_ID)) {
                    submitted_pointers += 1;
                }
            }
        }

        // Every 5 logical seconds: user interaction + business mark + viewport toggle
        if sec % 5 == 0 {
            let req_id = (sec / 5 + 1) as u32;
            clock.set_us(base_us + 995_000);
            recorder.record_tap(340.0, 800.0, Some(SEND_BTN_ID));
            recorder.record_input_state(INPUT_ID, BENCH_SECRET_CANARY, false, false);
            recorder.record_mark(MarkNamespace::Chat, MarkCode::Send, Some(req_id));
            recorder.record_mark(MarkNamespace::Agent, MarkCode::Finish, Some(req_id));
            submitted_misc += 4;
            if sec % 30 == 0 {
                let kb = if (sec / 30) % 2 == 0 { 302.0 } else { 34.0 };
                recorder.record_viewport(390.0, 844.0, [47.0, 0.0, kb, 0.0]);
                submitted_misc += 1;
            }
        }

        // Brief pacing yield every logical second (~120x real-time speedup) so the bounded 512 queue
        // reflects realistic async consumption rather than unbounded zero-delay synthetic bursts.
        thread::sleep(Duration::from_millis(8));

        let cur_delta = live_heap_bytes().saturating_sub(baseline_heap);
        if cur_delta > max_steady_heap_delta {
            max_steady_heap_delta = cur_delta;
        }
    }

    // Allow writer thread to drain remaining queued events before reading steady-state memory.
    thread::sleep(Duration::from_millis(120));
    let record_wall_s = wall_start.elapsed().as_secs_f64();
    let resident_heap_delta = live_heap_bytes().saturating_sub(baseline_heap);
    let recording_peak_delta = peak_heap_bytes().saturating_sub(baseline_heap);

    // Reset peak right before finish + .nshrec.zst export so we measure exact export transient peak memory
    reset_heap_peak();
    let t_finish = Instant::now();
    let trace = recorder.finish().expect("finish 5-min session");
    let finish_ms = t_finish.elapsed().as_secs_f64() * 1000.0;

    let t_enc = Instant::now();
    let zst_bytes =
        encode_nshrec_zst_with_encoding(&trace, ContainerEncoding::Json, DEFAULT_ZSTD_LEVEL)
            .expect("encode zst");
    let zst_enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;

    let export_peak_delta = peak_heap_bytes().saturating_sub(baseline_heap);

    let t_json = Instant::now();
    let compact_json = serde_json::to_vec(&trace).expect("serialize compact json");
    let compact_json_ms = t_json.elapsed().as_secs_f64() * 1000.0;

    // Decode & full protocol validation timing
    let t_dec = Instant::now();
    let (decoded, _header, val_report) =
        decode_nshrec_zst(&zst_bytes, ImportLimits::default()).expect("decode & validate zst");
    let zst_dec_ms = t_dec.elapsed().as_secs_f64() * 1000.0;

    validate_trace_file(&trace, ImportLimits::default()).expect("validate trace");
    assert_eq!(decoded.events.len(), trace.events.len());

    // Privacy check: zero canary secret in serialized trace
    let json_str = std::str::from_utf8(&compact_json).expect("utf8 json");
    assert!(
        !json_str.contains(BENCH_SECRET_CANARY),
        "FATAL: canary secret leaked into 5-min stress trace!"
    );

    let checkpoint_count = trace
        .events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::Checkpoint { .. }))
        .count();

    let committed_batches = trace.integrity.committed_batches;
    let applied_batches = trace.integrity.applied_batches;
    let evicted_checkpoints = trace.integrity.evicted_checkpoints;
    let trace_gap_count = trace.integrity.gap_count;
    let total_checkpoints_emitted = checkpoint_count as u64 + evicted_checkpoints as u64;

    let compact_len = compact_json.len();
    let zst_len = zst_bytes.len();
    let ratio = compact_len as f64 / zst_len as f64;
    let savings_pct = (1.0 - (zst_len as f64 / compact_len as f64)) * 100.0;

    let retained_duration_s = trace.time_range.duration_us as f64 / 1_000_000.0;
    let dropped_scrolls = recorder.dropped_scroll_events();
    let dropped_pointers = recorder.dropped_pointer_events();

    // Verify harness Core baseline didn't grow unexpectedly after dropping trace/buffers
    drop(decoded);
    drop(zst_bytes);
    drop(compact_json);
    drop(trace);
    drop(sink);
    drop(recorder);
    let post_drop_delta = live_heap_bytes().saturating_sub(baseline_heap);

    println!("\n=== [2] 5-Minute Continuous High-Pressure Session (360s logical -> 5-min ring window) ===");
    println!(
        "wall_time={:.2}s | logical_simulated={}s | retained_window={:.2}s",
        record_wall_s, total_logical_secs, retained_duration_s
    );
    println!(
        "submitted: commits={} applied={} scrolls={} (dropped={}) pointers={} (dropped={}) misc={}",
        submitted_commits,
        submitted_applied,
        submitted_scrolls,
        dropped_scrolls,
        submitted_pointers,
        dropped_pointers,
        submitted_misc
    );
    println!(
        "trace integrity: committed_batches={} | applied_batches={} | retained_events={} | checkpoints_retained={} | evicted_checkpoints={} | total_checkpoints_emitted={} | gaps={} | max_nodes_seen={}",
        committed_batches,
        applied_batches,
        val_report.event_count,
        checkpoint_count,
        evicted_checkpoints,
        total_checkpoints_emitted,
        trace_gap_count,
        val_report.max_nodes_seen
    );
    println!(
        "memory (exact Rust global tracking allocator delta vs pre-recorder baseline):"
    );
    println!(
        "  recording steady resident delta : {:.2} MiB ({:.1} KiB) [budget <= 16.00 MiB -> {}]",
        mib(resident_heap_delta),
        kib(resident_heap_delta),
        if resident_heap_delta <= 16 * 1024 * 1024 { "PASS" } else { "OVER BUDGET" }
    );
    println!(
        "  recording max sampled delta     : {:.2} MiB ({:.1} KiB) | recording peak delta: {:.2} MiB ({:.1} KiB)",
        mib(max_steady_heap_delta),
        kib(max_steady_heap_delta),
        mib(recording_peak_delta),
        kib(recording_peak_delta)
    );
    println!(
        "  export transient peak delta     : {:.2} MiB ({:.1} KiB) (finish() + .nshrec.zst encode)",
        mib(export_peak_delta),
        kib(export_peak_delta)
    );
    println!(
        "  post-drop core residual delta   : {:.1} KiB (confirms baseline isolation)",
        kib(post_drop_delta)
    );
    println!("export size & speed (Zstd level {DEFAULT_ZSTD_LEVEL}):");
    println!(
        "  finish() build_trace : {:.2} ms",
        finish_ms
    );
    println!(
        "  Compact JSON         : {} B ({:.2} MiB) | serialize={:.2} ms",
        compact_len,
        mib(compact_len),
        compact_json_ms
    );
    println!(
        "  .nshrec.zst (JSON)   : {} B ({:.2} KiB) | ratio={:.2}x (-{:.1}%) | encode={:.2} ms | decode+validate={:.2} ms",
        zst_len,
        kib(zst_len),
        ratio,
        savings_pct,
        zst_enc_ms,
        zst_dec_ms
    );
    println!("  privacy canary check : PASS (0 leaks)");
}

fn main() {
    println!("nsh-replay Release Stress Benchmark");
    println!("===================================");
    run_hot_path_small_batches();
    run_hot_path_500_node_burst();
    run_5min_high_pressure_session();
}
