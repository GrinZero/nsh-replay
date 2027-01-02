//! Honest Three-State A / B / C Benchmark Harness for `nsh-replay` v0.0.3 (0-Patch, `format_version = 3`).
//!
//! Measures identical deterministic multi-surface UI workloads across:
//! - **Group A (No SDK Baseline)**: pure host layout/scroll/input state updates with zero SDK code.
//! - **Group B (SDK Integrated, Disabled)**:
//!   - `B-dormant`: `SessionRecorderV3` created with `start_active: false, StandbyMode::Dormant`
//!   - `B-ready`:   `SessionRecorderV3` created with `start_active: false, StandbyMode::RegistryReady`
//! - **Group C (Recording Active)**:
//!   - `C1`: Active L1 TSX + SpatialPrivacyIndex redaction + bounded queue
//!   - `C2`: Active L1 + periodic on-demand L2 `ProbeDriver` redacted snapshots
//!   - `C3`: Continuous 5-minute logical Flight Recorder ring stress + `.nshrec.zst` export
//!
//! Reports exact measured p50/p95/p99, B-A, C1-B, C1-A deltas, and exact Rust heap via
//! `TrackingAllocator` — NEVER pre-fills "zero overhead".

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use nsh_replay_protocol::{
    ContainerEncoding, DEFAULT_ZSTD_LEVEL, ImportLimits, Insets, MarkCode, MarkNamespace,
    NodeRefId, NodeStyle, PointerEventsMode, PointerPhase, PrivacyLevel, PrivacyPolicy,
    SurfaceDescriptor, SurfaceKind, TargetResolution, TouchPhase, ViewKindTag, ViewportState,
    decode_nshrec_zst, encode_nshrec_zst_with_encoding, validate_trace_file,
};
use nsh_replay_recorder::{
    ManualClock, NodeRegistration, PlatformProbe, ProbeBudget, ProbeCapabilities, ProbeDriver,
    ProbeError, ProbeNode, ProbeRequest, RecorderConfig, SessionRecorderV3, StandbyMode,
    SurfaceSnapshot,
};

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

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Deterministic simulated host UI state shared identically across A, B, and C!
struct HostUiState {
    frames: BTreeMap<u32, [f32; 4]>,
    scroll_y: f32,
    taps: u64,
    pwd_chars: usize,
}

impl HostUiState {
    fn new() -> Self {
        let mut frames = BTreeMap::new();
        for id in 10..60u32 {
            frames.insert(id, [16.0, (id as f32) * 20.0, 358.0, 48.0]);
        }
        Self {
            frames,
            scroll_y: 0.0,
            taps: 0,
            pwd_chars: 0,
        }
    }

    #[inline]
    fn tick(&mut self, step: usize) {
        let id = 10 + (step % 50) as u32;
        if let Some(f) = self.frames.get_mut(&id) {
            f[1] += 0.5;
            f[3] = 48.0 + ((step % 5) as f32) * 4.0;
        }
        self.scroll_y = (step as f32) * 1.25;
        if step.is_multiple_of(20) {
            self.taps += 1;
        }
        if step.is_multiple_of(15) {
            self.pwd_chars = (self.pwd_chars + 1) % 24;
        }
        black_box(&self.frames);
        black_box(self.scroll_y);
    }
}

struct SyntheticBenchProbe;

impl PlatformProbe for SyntheticBenchProbe {
    fn platform_name(&self) -> &'static str {
        "synthetic-bench-probe"
    }

    fn capabilities(&self) -> ProbeCapabilities {
        ProbeCapabilities {
            read_only_tree: true,
            hit_test: false,
            insets: true,
            scroll_state: false,
            runs_on_main_thread: false,
            background_mta_only: true,
        }
    }

    fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
        let mut nodes = Vec::with_capacity(24);
        for i in 1..=24u32 {
            nodes.push(ProbeNode {
                native_local_id: i,
                parent_native_id: if i == 1 { None } else { Some(1) },
                linked_node_id: Some(i),
                kind: if i == 12 {
                    ViewKindTag::Input
                } else {
                    ViewKindTag::View
                },
                raw_identifier: if i == 12 {
                    Some("password-input".to_string())
                } else {
                    None
                },
                is_secure_input: i == 12,
                frame: [16.0, (i as f32) * 28.0, 358.0, 24.0],
                hidden: false,
                alpha: 1.0,
                clips_to_bounds: false,
                z_order: i,
            });
        }
        Ok(SurfaceSnapshot {
            surface_id: req.surface_id,
            epoch: req.epoch,
            viewport: ViewportState::default(),
            nodes,
            partial: false,
            partial_reason: None,
            elapsed_us: 35,
        })
    }
}

#[derive(Debug, Clone)]
struct BenchSummary {
    name: &'static str,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    mean_us: f64,
    heap_delta_kib: f64,
}

fn measure_group(
    name: &'static str,
    rounds: usize,
    ticks_per_round: usize,
    recorder: Option<&Arc<SessionRecorderV3>>,
    probe_driver: Option<&ProbeDriver>,
    clock: Option<&Arc<ManualClock>>,
) -> BenchSummary {
    let base_heap = live_heap_bytes();
    let mut tick_latencies_us = Vec::with_capacity(rounds * ticks_per_round);

    for r in 0..rounds {
        let mut host = HostUiState::new();
        for step in 0..ticks_per_round {
            let global_step = r * ticks_per_round + step;
            let t0 = Instant::now();
            host.tick(global_step);

            if let Some(rec) = recorder {
                if let Some(clk) = clock {
                    clk.advance_us(16_666);
                }
                let node_id = 10 + (global_step % 50) as u32;
                let frame = host.frames[&node_id];
                rec.update_node(1, node_id, 1, Some(frame), None, None, None, None);
                rec.record_scroll(
                    1,
                    30,
                    1,
                    [0.0, host.scroll_y],
                    None,
                    None,
                    1.0,
                    step % 30 == 0,
                );
                if global_step.is_multiple_of(20) {
                    rec.record_touch(
                        1,
                        TouchPhase::Start,
                        1,
                        180.0,
                        420.0,
                        None,
                        Some(NodeRefId {
                            node_id,
                            generation: 1,
                        }),
                        TargetResolution::NodeRefExact,
                    );
                }
                if global_step.is_multiple_of(15) {
                    rec.record_input_state(
                        1,
                        95,
                        1,
                        true,
                        true,
                        false,
                        Some("password-input"),
                        || Some(host.pwd_chars as u32),
                    );
                }
                if let Some(drv) = probe_driver
                    && global_step.is_multiple_of(250)
                    && rec.is_active()
                {
                    let ep = rec.current_epoch();
                    if let Ok((vp, nodes, partial, reason)) = drv.capture_redacted_sync(
                        ProbeRequest::for_surface(1, ep, ProbeBudget::default()),
                        || rec.current_epoch(),
                    ) {
                        rec.record_native_snapshot(1, ep, vp, nodes, partial, reason);
                    }
                }
            }

            let dt_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            tick_latencies_us.push(dt_us);
        }
    }

    let heap_delta_kib = kib(live_heap_bytes().saturating_sub(base_heap));
    let mean_us = tick_latencies_us.iter().sum::<f64>() / tick_latencies_us.len().max(1) as f64;
    tick_latencies_us.sort_by(|a, b| a.total_cmp(b));

    BenchSummary {
        name,
        p50_us: percentile(&tick_latencies_us, 0.50),
        p95_us: percentile(&tick_latencies_us, 0.95),
        p99_us: percentile(&tick_latencies_us, 0.99),
        mean_us,
        heap_delta_kib,
    }
}

fn setup_recorder(
    start_active: bool,
    standby_mode: StandbyMode,
) -> (Arc<SessionRecorderV3>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(0));
    let cfg = RecorderConfig {
        start_active,
        standby_mode,
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());
    for id in 10..60u32 {
        rec.register_node(NodeRegistration {
            surface_id: 1,
            node_id: id,
            generation: 1,
            parent: Some(0),
            view_kind: if id == 30 {
                ViewKindTag::Scroll
            } else {
                ViewKindTag::View
            },
            role_code: None,
            raw_test_id: None,
            own_privacy: Some(PrivacyLevel::MaskText),
            frame: [16.0, (id as f32) * 20.0, 358.0, 48.0],
            style: NodeStyle::default(),
            raw_text: None,
            text_style: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        });
    }
    (rec, clock)
}

fn run_five_minute_flight_recorder_stress() {
    let pre_live = live_heap_bytes();
    reset_heap_peak();

    let clock = Arc::new(ManualClock::new(0));
    let cfg = RecorderConfig {
        session_id: "sess_bench_5min_v3".to_string(),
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
                    h: 240.0,
                    insets: Insets::default(),
                    scale_factor: 2.0,
                },
            },
        ],
        ..Default::default()
    };
    let rec = SessionRecorderV3::start_with_clock(cfg, clock.clone());

    for id in 10..40u32 {
        rec.register_node(NodeRegistration {
            surface_id: 1,
            node_id: id,
            generation: 1,
            parent: Some(0),
            view_kind: ViewKindTag::View,
            role_code: None,
            raw_test_id: None,
            own_privacy: Some(PrivacyLevel::MaskText),
            frame: [16.0, (id as f32) * 22.0, 358.0, 42.0],
            style: NodeStyle::default(),
            raw_text: Some("CANARY_BENCH_SECRET_999".to_string()),
            text_style: None,
            scroll_content: None,
            modal: None,
            placeholder: None,
            pointer_events: PointerEventsMode::Auto,
        });
    }

    // Simulate 360 seconds at 10 Hz updates + 30 Hz scroll/pointer feeding the 5-min / 16 MiB ring.
    for sec in 0..360u64 {
        for sub in 0..10u64 {
            clock.set_us(sec * 1_000_000 + sub * 100_000);
            let nid = 10 + ((sec * 10 + sub) % 30) as u32;
            rec.update_node(
                1,
                nid,
                1,
                Some([16.0, (nid as f32) * 22.0 + (sub as f32), 358.0, 42.0]),
                None,
                Some("CANARY_BENCH_SECRET_999"),
                None,
                None,
            );
            rec.record_scroll(
                1,
                10,
                1,
                [0.0, (sec * 10 + sub) as f32],
                None,
                None,
                1.0,
                sub == 9,
            );
            rec.record_pointer(1, PointerPhase::Move, 180.0, 320.0 + (sub as f32), None);
        }
        if sec % 30 == 0 {
            rec.record_mark(
                1,
                MarkNamespace::Agent,
                MarkCode::FirstOutput,
                Some(sec as u32),
            );
        }
        std::thread::sleep(std::time::Duration::from_micros(150));
    }

    let steady_delta = live_heap_bytes().saturating_sub(pre_live);
    let rec_peak_delta = peak_heap_bytes().saturating_sub(pre_live);

    let t_fin = Instant::now();
    let trace = rec.finish().expect("finish 5-min stress");
    let finish_ms = t_fin.elapsed().as_secs_f64() * 1000.0;

    let t_enc = Instant::now();
    let zst = encode_nshrec_zst_with_encoding(&trace, ContainerEncoding::Json, DEFAULT_ZSTD_LEVEL)
        .expect("encode zst");
    let enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;
    let export_peak_delta = peak_heap_bytes().saturating_sub(pre_live);

    let compact_json = serde_json::to_vec(&trace).expect("compact json");
    assert!(
        !String::from_utf8_lossy(&compact_json).contains("CANARY_BENCH_SECRET_999"),
        "canary leaked!"
    );

    let t_dec = Instant::now();
    let (_, _, report) = decode_nshrec_zst(&zst, ImportLimits::default()).expect("decode zst");
    let dec_ms = t_dec.elapsed().as_secs_f64() * 1000.0;
    validate_trace_file(&trace, ImportLimits::default()).expect("valid stress trace");

    println!(
        "\n=== Group C3: Continuous 5-Minute Flight Recorder Stress (360s logical -> 300s ring) ==="
    );
    println!(
        "Retained events: {} | Evicted keyframes: {} | Gaps: {} | Window: {:.2}s",
        report.event_count,
        trace.integrity.evicted_keyframes,
        report.gap_count,
        trace.time_range.duration_us as f64 / 1_000_000.0
    );
    println!(
        "Steady heap delta: {:.2} MiB | Recording peak: {:.2} MiB | Export peak: {:.2} MiB (budget <= 16.00 MiB)",
        mib(steady_delta),
        mib(rec_peak_delta),
        mib(export_peak_delta)
    );
    println!(
        "Compact JSON: {:.2} KiB -> .nshrec.zst: {:.2} KiB ({:.2}x) | finish={:.2}ms enc={:.2}ms dec+validate={:.2}ms",
        kib(compact_json.len()),
        kib(zst.len()),
        compact_json.len() as f64 / zst.len().max(1) as f64,
        finish_ms,
        enc_ms,
        dec_ms
    );
}

fn main() {
    let rounds = 10usize;
    let ticks_per_round = 1_000usize;

    // Group A: No SDK Baseline
    let a = measure_group(
        "A  No-SDK Baseline",
        rounds,
        ticks_per_round,
        None,
        None,
        None,
    );

    // Group B-dormant: SDK integrated, disabled, Dormant standby
    let (rec_bd, clk_bd) = setup_recorder(false, StandbyMode::Dormant);
    let b_dormant = measure_group(
        "B1 SDK Off (Dormant)",
        rounds,
        ticks_per_round,
        Some(&rec_bd),
        None,
        Some(&clk_bd),
    );
    let _ = rec_bd.finish();

    // Group B-ready: SDK integrated, disabled, RegistryReady standby
    let (rec_br, clk_br) = setup_recorder(false, StandbyMode::RegistryReady);
    let b_ready = measure_group(
        "B2 SDK Off (RegistryReady)",
        rounds,
        ticks_per_round,
        Some(&rec_br),
        None,
        Some(&clk_br),
    );
    let _ = rec_br.finish();

    // Group C1: SDK Recording Active (L1 only)
    let (rec_c1, clk_c1) = setup_recorder(true, StandbyMode::RegistryReady);
    let c1 = measure_group(
        "C1 Recording Active (L1)",
        rounds,
        ticks_per_round,
        Some(&rec_c1),
        None,
        Some(&clk_c1),
    );
    let _ = rec_c1.finish();

    // Group C2: SDK Recording Active (L1 + On-Demand L2 Probe)
    let (rec_c2, clk_c2) = setup_recorder(true, StandbyMode::RegistryReady);
    let driver = ProbeDriver::new(Arc::new(SyntheticBenchProbe), PrivacyPolicy::default());
    let c2 = measure_group(
        "C2 Recording Active (L1+L2)",
        rounds,
        ticks_per_round,
        Some(&rec_c2),
        Some(&driver),
        Some(&clk_c2),
    );
    let _ = rec_c2.finish();

    println!(
        "=== Honest Three-State A / B / C Workload Benchmark ({} rounds x {} ticks = {} ticks/group) ===",
        rounds,
        ticks_per_round,
        rounds * ticks_per_round
    );
    println!(
        "{:<28} | {:>8} | {:>8} | {:>8} | {:>8} | {:>10}",
        "Group", "p50 (µs)", "p95 (µs)", "p99 (µs)", "mean(µs)", "ΔHeap(KiB)"
    );
    println!(
        "{:-<28}-+-{:-<8}-+-{:-<8}-+-{:-<8}-+-{:-<8}-+-{:-<10}",
        "", "", "", "", "", ""
    );
    for row in [&a, &b_dormant, &b_ready, &c1, &c2] {
        println!(
            "{:<28} | {:>8.3} | {:>8.3} | {:>8.3} | {:>8.3} | {:>10.1}",
            row.name, row.p50_us, row.p95_us, row.p99_us, row.mean_us, row.heap_delta_kib
        );
    }

    println!("\n=== Paired Deltas (Honest Non-Zero Overhead Accounting) ===");
    println!(
        "B1 (Dormant Off)       - A: p50 {:+.3} µs | p95 {:+.3} µs | mean {:+.3} µs",
        b_dormant.p50_us - a.p50_us,
        b_dormant.p95_us - a.p95_us,
        b_dormant.mean_us - a.mean_us
    );
    println!(
        "B2 (RegistryReady Off) - A: p50 {:+.3} µs | p95 {:+.3} µs | mean {:+.3} µs",
        b_ready.p50_us - a.p50_us,
        b_ready.p95_us - a.p95_us,
        b_ready.mean_us - a.mean_us
    );
    println!(
        "C1 (L1 Active)         - B2: p50 {:+.3} µs | p95 {:+.3} µs | mean {:+.3} µs",
        c1.p50_us - b_ready.p50_us,
        c1.p95_us - b_ready.p95_us,
        c1.mean_us - b_ready.mean_us
    );
    println!(
        "C1 (L1 Active)         - A: p50 {:+.3} µs | p95 {:+.3} µs | mean {:+.3} µs",
        c1.p50_us - a.p50_us,
        c1.p95_us - a.p95_us,
        c1.mean_us - a.mean_us
    );
    println!(
        "C2 (L1+L2 Probe)       - A: p50 {:+.3} µs | p95 {:+.3} µs | mean {:+.3} µs",
        c2.p50_us - a.p50_us,
        c2.p95_us - a.p95_us,
        c2.mean_us - a.mean_us
    );

    run_five_minute_flight_recorder_stress();
}
