pub mod ios;
pub mod macos;
pub mod windows;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nsh_replay_protocol::{
    Insets, NativeProbeNodeSnapshot, PrivacyLevel, PrivacyPolicy, ViewKindTag, ViewportState,
};
use thiserror::Error;

pub type SurfaceId = u32;

/// Declares platform-specific capabilities and execution thread rules for a `PlatformProbe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProbeCapabilities {
    /// Can capture an on-demand read-only view/accessibility tree snapshot.
    pub read_only_tree: bool,
    /// Can perform a read-only point hit query (e.g. Windows UIA `ElementFromPoint` fallback).
    pub hit_test: bool,
    /// Can query OS safe-area / keyboard insets.
    pub insets: bool,
    /// Can query native scroll container offsets.
    pub scroll_state: bool,
    /// Must execute read-only traversal on the UI main thread (macOS AppKit / iOS UIKit).
    pub runs_on_main_thread: bool,
    /// Must execute ONLY on an isolated `COINIT_MULTITHREADED` background MTA thread and
    /// immediately `Drop` its automation client after each snapshot (Windows UIA redline!).
    pub background_mta_only: bool,
}

/// Top-left origin logical Points bounds `[x, y, w, h]` plus read-only view metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeNode {
    pub native_local_id: u32,
    pub parent_native_id: Option<u32>,
    pub linked_node_id: Option<u32>,
    pub kind: ViewKindTag,
    /// Raw accessibility/test identifier read from the OS view; redacted via allowlist BEFORE enqueue.
    pub raw_identifier: Option<String>,
    /// True if native control is a secure password entry (`NSSecureTextField`, `isSecureTextEntry`, UIA `IsPassword`).
    pub is_secure_input: bool,
    /// Top-left origin logical Points `[x, y, w, h]`.
    pub frame: [f32; 4],
    pub hidden: bool,
    pub alpha: f32,
    pub clips_to_bounds: bool,
    pub z_order: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeHit {
    pub native_local_id: u32,
    pub raw_identifier: Option<String>,
    pub frame: [f32; 4],
    pub z_order: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProbeInsets {
    pub safe_area: [f32; 4],
    pub keyboard: [f32; 4],
}

impl From<ProbeInsets> for Insets {
    fn from(v: ProbeInsets) -> Self {
        Self {
            safe_area: v.safe_area,
            keyboard: v.keyboard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeScrollState {
    pub native_local_id: u32,
    pub offset: [f32; 2],
    pub content_size: [f32; 2],
    pub viewport_size: [f32; 2],
    pub zoom_scale: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceSnapshot {
    pub surface_id: SurfaceId,
    pub epoch: u32,
    pub viewport: ViewportState,
    pub nodes: Vec<ProbeNode>,
    pub partial: bool,
    pub partial_reason: Option<String>,
    pub elapsed_us: u64,
}

/// Strict safety budget for every on-demand native snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeBudget {
    /// Hard wall-clock timeout per snapshot (recommended 200..500 ms for Windows MTA UIA, 2..5 ms for Apple main thread).
    pub timeout_ms: u64,
    /// Maximum nodes captured per snapshot before truncating cleanly with `partial = true`.
    pub max_nodes: usize,
    /// Maximum view hierarchy depth.
    pub max_depth: usize,
}

impl Default for ProbeBudget {
    fn default() -> Self {
        Self {
            timeout_ms: 250,
            max_nodes: 500,
            max_depth: 64,
        }
    }
}

/// Request passed to `PlatformProbe::request_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRequest {
    pub surface_id: SurfaceId,
    pub epoch: u32,
    /// Deterministic root marker mounted by `SurfaceObserverRoot` (`"nsh-surface:<surface_id>"`).
    pub root_marker: String,
    pub budget: ProbeBudget,
}

impl ProbeRequest {
    pub fn for_surface(surface_id: SurfaceId, epoch: u32, budget: ProbeBudget) -> Self {
        Self {
            surface_id,
            epoch,
            root_marker: format!("nsh-surface:{surface_id}"),
            budget,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProbeError {
    #[error("platform probe is not implemented or disabled on this target")]
    Unsupported,
    #[error("native host application or window is unavailable")]
    HostUnavailable,
    #[error("surface root '{0}' not found among app-owned visible windows")]
    SurfaceNotFound(String),
    #[error("snapshot request exceeded timeout budget ({0} ms)")]
    Timeout(u64),
    #[error("another snapshot request is already in-flight for surface {0}")]
    InFlight(SurfaceId),
    #[error("stale epoch response discarded (expected {expected}, got {actual})")]
    StaleEpoch { expected: u32, actual: u32 },
    #[error("platform probe failed: {0}")]
    Backend(String),
}

/// Pluggable, non-blocking, on-demand, read-only native platform probe contract.
///
/// Architectural invariants across all platforms (macOS / iOS / Windows):
/// 1. **Zero persistent listeners**: Implementations MUST NOT install global UIA/AX event hooks.
///    Acquire only for a single on-demand snapshot and immediately release (`Drop`).
/// 2. **No UI-thread deadlocks**: Windows UIA implementations MUST execute inside a dedicated
///    `COINIT_MULTITHREADED` MTA worker thread with a bounded timeout (200..500 ms).
///    Apple AppKit/UIKit implementations dispatch read-only traversal on the main thread under
///    a strict node/time budget.
/// 3. **Top-left origin logical Points**: Every returned `ProbeNode.frame` and `ViewportState`
///    MUST be normalized to top-left origin logical Points matching NSH TSX `pageX/pageY`.
/// 4. **Zero plaintext reads**: Implementations MUST NEVER read text content, input values,
///    or password character lengths from native views/UIA elements.
pub trait PlatformProbe: Send + Sync + 'static {
    fn platform_name(&self) -> &'static str;
    fn capabilities(&self) -> ProbeCapabilities;

    /// Executes a single on-demand read-only snapshot for `req.surface_id` matching `req.root_marker`.
    fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError>;

    /// Optional read-only hit query at top-left logical Points `(x, y)` on `surface_id`.
    fn probe_hit(
        &self,
        _surface_id: SurfaceId,
        _epoch: u32,
        _x: f32,
        _y: f32,
    ) -> Result<Option<ProbeHit>, ProbeError> {
        Ok(None)
    }
}

/// Default zero-platform-dependency probe (enables immediate compilation & L1+L3 operation
/// on Linux CI, Windows before UIA wiring, and headless environments).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopPlatformProbe;

impl PlatformProbe for NoopPlatformProbe {
    fn platform_name(&self) -> &'static str {
        "noop"
    }

    fn capabilities(&self) -> ProbeCapabilities {
        ProbeCapabilities::default()
    }

    fn request_snapshot(&self, _req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
        Err(ProbeError::Unsupported)
    }
}

/// Redacts a raw `SurfaceSnapshot` in-place on the probe/caller thread BEFORE it crosses into
/// the recorder queue:
/// - Resolves `PrivacyLevel` from `raw_identifier` + `is_secure_input` + parent inheritance.
/// - Drops ALL interior children of any `MaskSubtree` or `is_secure_input` node.
/// - Strips non-allowlisted `raw_identifier` strings (never keeps dynamic IDs or user labels).
pub fn redact_probe_snapshot(
    snapshot: &SurfaceSnapshot,
    policy: &PrivacyPolicy,
) -> Vec<NativeProbeNodeSnapshot> {
    use std::collections::BTreeMap;

    let mut effective_levels: BTreeMap<u32, PrivacyLevel> = BTreeMap::new();
    let mut parent_map: BTreeMap<u32, Option<u32>> = BTreeMap::new();
    let mut own_map: BTreeMap<u32, PrivacyLevel> = BTreeMap::new();

    for n in &snapshot.nodes {
        parent_map.insert(n.native_local_id, n.parent_native_id);
        let own = if n.is_secure_input {
            PrivacyLevel::MaskSubtree
        } else {
            policy.resolve_marker(n.raw_identifier.as_deref())
        };
        own_map.insert(n.native_local_id, own);
    }

    for n in &snapshot.nodes {
        let mut eff = own_map
            .get(&n.native_local_id)
            .copied()
            .unwrap_or(PrivacyLevel::MaskText);
        let mut cur = n.parent_native_id;
        let mut visited = BTreeSet::new();
        visited.insert(n.native_local_id);
        while let Some(pid) = cur {
            if !visited.insert(pid) {
                break;
            }
            if let Some(&p_own) = own_map.get(&pid) {
                eff = PrivacyLevel::inherit(eff, p_own);
            }
            cur = parent_map.get(&pid).copied().flatten();
        }
        effective_levels.insert(n.native_local_id, eff);
    }

    let mut out = Vec::with_capacity(snapshot.nodes.len());
    for n in &snapshot.nodes {
        let parent_is_masked_subtree = n
            .parent_native_id
            .and_then(|pid| effective_levels.get(&pid))
            .is_some_and(|&lvl| lvl == PrivacyLevel::MaskSubtree);
        if parent_is_masked_subtree {
            // Strip interior children of MaskSubtree / secure inputs completely!
            continue;
        }
        let privacy = effective_levels
            .get(&n.native_local_id)
            .copied()
            .unwrap_or(PrivacyLevel::MaskText);
        let test_id_code = policy.allowlist_test_id(n.raw_identifier.as_deref());
        out.push(NativeProbeNodeSnapshot {
            native_local_id: n.native_local_id,
            parent_native_id: n.parent_native_id,
            linked_node_id: n.linked_node_id,
            kind: n.kind,
            test_id_code,
            privacy,
            frame: n.frame,
            hidden: n.hidden,
            alpha: n.alpha.clamp(0.0, 1.0),
            clips_to_bounds: n.clips_to_bounds,
            z_order: n.z_order,
        });
    }
    out
}

/// Async / single-flight driver around any `PlatformProbe`.
///
/// Guarantees:
/// - At most 1 in-flight snapshot request per `surface_id`.
/// - Enforces timeout budget & discards stale `epoch` responses.
/// - Redacts on the worker thread BEFORE touching `SessionRecorderV3`.
pub struct ProbeDriver {
    probe: Arc<dyn PlatformProbe>,
    policy: PrivacyPolicy,
    in_flight: Arc<Mutex<BTreeSet<SurfaceId>>>,
}

impl ProbeDriver {
    pub fn new(probe: Arc<dyn PlatformProbe>, policy: PrivacyPolicy) -> Self {
        Self {
            probe,
            policy,
            in_flight: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    pub fn capabilities(&self) -> ProbeCapabilities {
        self.probe.capabilities()
    }

    pub fn is_in_flight(&self, surface_id: SurfaceId) -> bool {
        self.in_flight
            .lock()
            .map(|g| g.contains(&surface_id))
            .unwrap_or(false)
    }

    /// Executes a single-flight on-demand snapshot with timeout & epoch verification,
    /// redacting the result before returning it to the caller/recorder.
    pub fn capture_redacted_sync<F>(
        &self,
        req: ProbeRequest,
        current_epoch_fn: F,
    ) -> Result<
        (
            ViewportState,
            Vec<NativeProbeNodeSnapshot>,
            bool,
            Option<String>,
        ),
        ProbeError,
    >
    where
        F: Fn() -> u32,
    {
        let sid = req.surface_id;
        let expected_epoch = req.epoch;
        let timeout_ms = req.budget.timeout_ms;

        {
            let mut guard = self
                .in_flight
                .lock()
                .map_err(|_| ProbeError::Backend("in_flight lock poisoned".to_string()))?;
            if !guard.insert(sid) {
                return Err(ProbeError::InFlight(sid));
            }
        }

        struct FlightGuard {
            set: Arc<Mutex<BTreeSet<SurfaceId>>>,
            sid: SurfaceId,
        }
        impl Drop for FlightGuard {
            fn drop(&mut self) {
                if let Ok(mut g) = self.set.lock() {
                    g.remove(&self.sid);
                }
            }
        }
        let _guard = FlightGuard {
            set: Arc::clone(&self.in_flight),
            sid,
        };

        let started = Instant::now();
        let snap = self.probe.request_snapshot(req)?;
        if started.elapsed() > Duration::from_millis(timeout_ms) && timeout_ms > 0 {
            return Err(ProbeError::Timeout(timeout_ms));
        }

        let live_epoch = current_epoch_fn();
        if snap.epoch != expected_epoch || live_epoch != expected_epoch {
            return Err(ProbeError::StaleEpoch {
                expected: live_epoch,
                actual: snap.epoch,
            });
        }

        let redacted_nodes = redact_probe_snapshot(&snap, &self.policy);
        Ok((
            snap.viewport,
            redacted_nodes,
            snap.partial,
            snap.partial_reason,
        ))
    }

    /// Spawns a non-blocking background thread to execute the probe request and invoke `on_done`
    /// with the redacted result. Never blocks the UI thread.
    pub fn spawn_capture<E, C>(
        self: &Arc<Self>,
        req: ProbeRequest,
        current_epoch_fn: E,
        on_done: C,
    ) -> Result<std::thread::JoinHandle<()>, ProbeError>
    where
        E: Fn() -> u32 + Send + 'static,
        C: FnOnce(
                Result<
                    (
                        ViewportState,
                        Vec<NativeProbeNodeSnapshot>,
                        bool,
                        Option<String>,
                    ),
                    ProbeError,
                >,
            ) + Send
            + 'static,
    {
        let driver = Arc::clone(self);
        std::thread::Builder::new()
            .name(format!("nsh-replay-probe-s{}", req.surface_id))
            .spawn(move || {
                let res = driver.capture_redacted_sync(req, current_epoch_fn);
                on_done(res);
            })
            .map_err(|e| ProbeError::Backend(format!("failed to spawn probe thread: {e}")))
    }
}
