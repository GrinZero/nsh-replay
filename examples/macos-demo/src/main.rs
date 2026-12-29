use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use nsh_core::{MountBatch, NodeId};
use nsh_engine::{Bundle, HostChannel};
use nsh_platform_macos::{
    AppOptions, AppSource, PlatformObserver, run_app, set_platform_observer, set_ui_sets,
};
use nsh_replay_protocol::{MarkCode, MarkNamespace, PointerPhase, PrivacyPolicy, ViewportState};
use nsh_replay_recorder::{RecorderConfig, SessionRecorder};
use serde_json::json;

const APP_TSX: &str = include_str!("../App.tsx");
const INITIAL_WIDTH: i32 = 540;
const INITIAL_HEIGHT: i32 = 800;

struct ReplayPlatformObserver {
    recorder: Arc<SessionRecorder>,
}

impl PlatformObserver for ReplayPlatformObserver {
    fn on_commit(&self, batch: &MountBatch) -> Option<u64> {
        self.recorder.record_mount_batch(batch)
    }

    fn on_applied(&self, batch_id: u64) {
        self.recorder.record_applied(&[batch_id]);
    }

    fn on_tap(&self, x: f32, y: f32, target: Option<NodeId>) {
        self.recorder.record_tap(x, y, target);
    }

    fn on_pointer_move(&self, x: f32, y: f32, target: Option<NodeId>) {
        self.recorder.record_pointer(x, y, PointerPhase::Move, target);
    }

    fn on_pointer_scroll(&self, x: f32, y: f32, target: Option<NodeId>) {
        self.recorder.record_pointer(x, y, PointerPhase::Scroll, target);
    }

    fn on_scroll(&self, id: NodeId, x: f32, y: f32, is_final: bool) {
        self.recorder.record_scroll(id, x, y, is_final);
    }

    fn on_viewport(&self, width: f32, height: f32) {
        self.recorder
            .record_viewport(width, height, [0.0, 0.0, 0.0, 0.0]);
    }

    fn on_input_state(&self, id: NodeId, char_len: usize, composing: bool, secure: bool) {
        if let Some(bid) = self
            .recorder
            .record_input_state_len(id, char_len, composing, secure)
        {
            // AppKit NSTextField already applied this keystroke on the main thread.
            self.recorder.record_applied(&[bid]);
        }
    }
}

fn parse_mark_namespace(raw: &str) -> Option<MarkNamespace> {
    match raw {
        "chat" => Some(MarkNamespace::Chat),
        "agent" => Some(MarkNamespace::Agent),
        "qa" => Some(MarkNamespace::Qa),
        "system" => Some(MarkNamespace::System),
        _ => None,
    }
}

fn parse_mark_code(raw: &str) -> Option<MarkCode> {
    match raw {
        "send" => Some(MarkCode::Send),
        "request_start" => Some(MarkCode::RequestStart),
        "first_output" => Some(MarkCode::FirstOutput),
        "finish" => Some(MarkCode::Finish),
        "error" => Some(MarkCode::Error),
        "bookmark" => Some(MarkCode::Bookmark),
        _ => None,
    }
}

fn build_demo_privacy_policy() -> PrivacyPolicy {
    // Allowlist strictly static UI chrome labels (zero user messages, zero inputs, zero secrets).
    let extra_static_labels = [
        "REC",
        "PAUSED",
        "macOS Native NSH",
        "停止录制",
        "开始录制",
        "隐私浮层",
        "导出回放",
        "回放器",
        "隐私保护与录制边界",
        "默认遵循 MaskSubtree > MaskText > SafeStatic 白名单脱敏策略。",
        "原生 Input 仅采集字符长度与 IME 状态；敏感卡片在跨线程前已剥离全部子节点。",
        "关闭浮层",
    ];
    let mut policy = PrivacyPolicy::default();
    for label in extra_static_labels {
        policy = policy.with_safe_static_label(label);
    }
    policy
}

fn repo_root_from_manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let repo_root = repo_root_from_manifest();
    let export_path = std::env::var("NSH_REPLAY_EXPORT_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root.join("real-macos-demo.nshrec.json"));
    let player_path = repo_root.join("nsh-replay.html");

    let ui_registry = nsh_base::registry();
    let compiled_js = nsh_bundler::compile_module(
        "App.tsx",
        APP_TSX,
        &[ui_registry.clone().into()],
    )
    .expect("compile examples/macos-demo/App.tsx");

    let config = RecorderConfig {
        session_id: "sess_macos_real_demo_001".to_string(),
        surface_id: 1,
        app_version: "nsh-replay-macos-demo 0.2.0".to_string(),
        platform: format!("macOS (nsh-platform-macos · {INITIAL_WIDTH}×{INITIAL_HEIGHT} pt)"),
        title: "Super-LOOI Real macOS NSH Demo".to_string(),
        initial_viewport: ViewportState {
            w: INITIAL_WIDTH as f32,
            h: INITIAL_HEIGHT as f32,
            inset: [0.0, 0.0, 0.0, 0.0],
        },
        privacy_policy: build_demo_privacy_policy(),
        ..RecorderConfig::default()
    };

    let recorder = SessionRecorder::start(config);
    set_platform_observer(Some(Arc::new(ReplayPlatformObserver {
        recorder: Arc::clone(&recorder),
    })));

    let host = HostChannel::new();

    {
        let rec = Arc::clone(&recorder);
        host.handle("replay.toggle", move |call| {
            let want_active = call
                .data()
                .get("active")
                .and_then(|v| v.as_bool())
                .unwrap_or(!rec.is_active());
            if want_active {
                rec.resume_capture();
            } else {
                rec.pause_or_stop_capture();
            }
            call.resolve(json!({
                "active": rec.is_active(),
                "batches": rec.assigned_batch_count(),
            }));
        });
    }

    {
        let rec = Arc::clone(&recorder);
        host.handle("replay.mark", move |call| {
            let data = call.data();
            let ns = data
                .get("namespace")
                .and_then(|v| v.as_str())
                .and_then(parse_mark_namespace);
            let code = data
                .get("code")
                .and_then(|v| v.as_str())
                .and_then(parse_mark_code);
            let req = data
                .get("request")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            if let (Some(ns), Some(code)) = (ns, code) {
                rec.record_mark(ns, code, req);
            }
            call.resolve(json!({ "ok": true }));
        });
    }

    {
        let rec = Arc::clone(&recorder);
        let export_path_clone = export_path.clone();
        let player_path_clone = player_path.clone();
        host.handle("replay.export", move |call| {
            let open_player = call
                .data()
                .get("openPlayer")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match rec.preview_snapshot() {
                Ok(trace) => match SessionRecorder::export_atomic(&trace, &export_path_clone) {
                    Ok(()) => {
                        eprintln!(
                            "[nsh-replay-macos-demo] Exported {} events (committed={}, applied={}) -> {}",
                            trace.events.len(),
                            trace.integrity.committed_batches,
                            trace.integrity.applied_batches,
                            export_path_clone.display()
                        );
                        if open_player && player_path_clone.exists() {
                            let _ = Command::new("open").arg(&player_path_clone).spawn();
                        }
                        call.resolve(json!({
                            "ok": true,
                            "path": export_path_clone.display().to_string(),
                            "events": trace.events.len(),
                            "committed": trace.integrity.committed_batches,
                            "applied": trace.integrity.applied_batches,
                        }));
                    }
                    Err(err) => {
                        eprintln!("[nsh-replay-macos-demo] Export failed: {err}");
                        call.resolve(json!({ "ok": false, "error": err.to_string() }));
                    }
                },
                Err(err) => {
                    call.resolve(json!({ "ok": false, "error": err.to_string() }));
                }
            }
        });
    }

    {
        let player_path_clone = player_path.clone();
        host.handle("replay.open_player", move |call| {
            if player_path_clone.exists() {
                let _ = Command::new("open").arg(&player_path_clone).spawn();
            }
            call.resolve(json!({ "ok": true }));
        });
    }

    set_ui_sets(vec![ui_registry]);

    let options = AppOptions {
        app_id: "dev.nsh.replay.macos-demo".to_string(),
        title: "Super-LOOI · NSH Replay macOS Demo".to_string(),
        size: (INITIAL_WIDTH, INITIAL_HEIGHT),
        host,
        ..AppOptions::default()
    };

    eprintln!(
        "[nsh-replay-macos-demo] Launching native macOS window ({INITIAL_WIDTH}x{INITIAL_HEIGHT}), export target: {}",
        export_path.display()
    );

    let mut bundle = Bundle::source(compiled_js);
    let mut caps = nsh_core::access::Capabilities::all();
    caps.host = vec!["replay.*".to_string()];
    bundle.policy.declared = Some(caps);

    run_app(AppSource::Bundle(bundle), options);

    // Cleanly detach observer & finalize recorder on window close
    set_platform_observer(None);
    let _ = recorder.finish();
}
