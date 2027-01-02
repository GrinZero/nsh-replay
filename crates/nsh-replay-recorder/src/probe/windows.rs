//! Windows on-demand background-MTA `IUIAutomation` probe + cross-platform DPI/UIA helpers.
//!
//! # Mandatory Windows UIA Redlines (see `docs/WINDOWS_ADAPTER_CONTRACT.md`)
//! 1. **NEVER call `IUIAutomation` on the UI main thread** (guaranteed deadlock against `WM_GETOBJECT`).
//!    Always run inside a dedicated `COINIT_MULTITHREADED` (MTA) worker thread with a 200..500 ms budget.
//! 2. **NEVER keep persistent UIA event listeners or long-lived `IUIAutomation` instances**:
//!    create `IUIAutomation` on demand, capture a single snapshot or hit, and `Drop` all COM objects
//!    in LIFO order before `CoUninitialize()` so `UiaClientsAreListening()` stays `false` when idle.
//! 3. **First-frame rAF & window validity guard + multi-window mapping**:
//!    enforce optional first-frame readiness, verify `IsWindow`, `IsWindowVisible`, and `!IsIconic`
//!    on current-process `NshWindow` / `NshPopup` windows via `EnumWindows`, and match
//!    `"nsh-surface:<surface_id>"` via UIA `AutomationId`; normalize physical screen rects via
//!    `ClientToScreen` + `GetDpiForWindow` into top-left logical Points.
//! 4. **Zero password length / plaintext read**:
//!    ALWAYS query `UIA_IsPasswordPropertyId` first; NEVER invoke `ValuePattern`, `TextPattern`,
//!    or `CurrentName` on any element; set `is_secure_input = true` and skip the entire subtree!
//! 5. **`ElementFromPoint` dual-evidence hit testing**:
//!    convert logical Points to physical screen pixels, call `IUIAutomation::ElementFromPoint`,
//!    verify current-process ownership and top-level `HWND` (detecting modal/popup occlusion),
//!    and apply identical password/sensitive redaction before returning `ProbeHit`.

use nsh_replay_protocol::{PrivacyLevel, ViewKindTag};

use super::SurfaceId;

/// Default NSH Windows host top-level window class names scanned via `EnumWindows`.
pub const DEFAULT_NSH_WINDOW_CLASSES: &[&str] = &["NshWindow", "NshPopup"];

/// Default wall-clock budget (ms) for Windows MTA UIA operations (within recommended 200..500 ms).
pub const DEFAULT_UIA_TIMEOUT_MS: u64 = 250;

/// Minimum recommended wall-clock timeout (ms) for Windows MTA UIA operations.
pub const MIN_RECOMMENDED_UIA_TIMEOUT_MS: u64 = 200;

/// Maximum recommended wall-clock timeout (ms) for Windows MTA UIA operations.
pub const MAX_RECOMMENDED_UIA_TIMEOUT_MS: u64 = 500;

// Standard Windows UIA control type IDs (`UIA_*ControlTypeId`), kept as pure constants
// so classification is unit-testable on Linux/macOS without Windows SDK dependencies.
const UIA_CONTROL_TYPE_BUTTON: i32 = 50000;
const UIA_CONTROL_TYPE_CHECKBOX: i32 = 50002;
const UIA_CONTROL_TYPE_COMBOBOX: i32 = 50003;
const UIA_CONTROL_TYPE_EDIT: i32 = 50004;
const UIA_CONTROL_TYPE_HYPERLINK: i32 = 50005;
const UIA_CONTROL_TYPE_IMAGE: i32 = 50006;
const UIA_CONTROL_TYPE_LIST: i32 = 50008;
const UIA_CONTROL_TYPE_RADIO_BUTTON: i32 = 50013;
const UIA_CONTROL_TYPE_SCROLLBAR: i32 = 50014;
const UIA_CONTROL_TYPE_TEXT: i32 = 50020;
const UIA_CONTROL_TYPE_TREE: i32 = 50023;
const UIA_CONTROL_TYPE_CUSTOM: i32 = 50025;
const UIA_CONTROL_TYPE_GROUP: i32 = 50026;
const UIA_CONTROL_TYPE_DATA_GRID: i32 = 50028;
const UIA_CONTROL_TYPE_DOCUMENT: i32 = 50030;
const UIA_CONTROL_TYPE_SPLIT_BUTTON: i32 = 50031;
const UIA_CONTROL_TYPE_WINDOW: i32 = 50032;
const UIA_CONTROL_TYPE_PANE: i32 = 50033;
const UIA_CONTROL_TYPE_TABLE: i32 = 50036;

/// Parses `"nsh-surface:<id>"` from a Windows UIA `AutomationId`.
pub fn parse_uia_surface_automation_id(automation_id: &str) -> Option<SurfaceId> {
    automation_id
        .trim()
        .strip_prefix("nsh-surface:")?
        .parse::<SurfaceId>()
        .ok()
}

/// Converts a Windows physical pixel bounding box `[left, top, right, bottom]` relative to the
/// window client origin `[client_left_px, client_top_px]` into top-left origin logical Points
/// using `scale_factor = GetDpiForWindow(hwnd) as f32 / 96.0`.
pub fn physical_px_rect_to_logical_points(
    screen_ltrb_px: [f32; 4],
    client_origin_px: [f32; 2],
    scale_factor: f32,
) -> [f32; 4] {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let x = (screen_ltrb_px[0] - client_origin_px[0]) / scale;
    let y = (screen_ltrb_px[1] - client_origin_px[1]) / scale;
    let w = (screen_ltrb_px[2] - screen_ltrb_px[0]).max(0.0) / scale;
    let h = (screen_ltrb_px[3] - screen_ltrb_px[1]).max(0.0) / scale;
    [x, y, w, h]
}

/// Converts a top-left origin logical Point `[x, y]` in a window's client space into physical
/// screen pixel coordinates suitable for `IUIAutomation::ElementFromPoint`.
pub fn logical_point_to_physical_screen_px(
    logical_xy: [f32; 2],
    client_origin_px: [f32; 2],
    scale_factor: f32,
) -> [i32; 2] {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let sx = (client_origin_px[0] + logical_xy[0] * scale).round() as i32;
    let sy = (client_origin_px[1] + logical_xy[1] * scale).round() as i32;
    [sx, sy]
}

/// Classifies a Windows UIA `UIA_CONTROLTYPE_ID` + `is_password` flag into a `ViewKindTag`.
pub fn classify_uia_control_type(control_type_id: i32, is_password: bool) -> ViewKindTag {
    if is_password {
        return ViewKindTag::Input;
    }
    match control_type_id {
        UIA_CONTROL_TYPE_BUTTON
        | UIA_CONTROL_TYPE_CHECKBOX
        | UIA_CONTROL_TYPE_RADIO_BUTTON
        | UIA_CONTROL_TYPE_HYPERLINK
        | UIA_CONTROL_TYPE_SPLIT_BUTTON => ViewKindTag::Button,
        UIA_CONTROL_TYPE_EDIT | UIA_CONTROL_TYPE_COMBOBOX => ViewKindTag::Input,
        UIA_CONTROL_TYPE_TEXT => ViewKindTag::Text,
        UIA_CONTROL_TYPE_IMAGE => ViewKindTag::Image,
        UIA_CONTROL_TYPE_LIST
        | UIA_CONTROL_TYPE_SCROLLBAR
        | UIA_CONTROL_TYPE_TREE
        | UIA_CONTROL_TYPE_DATA_GRID
        | UIA_CONTROL_TYPE_TABLE => ViewKindTag::Scroll,
        UIA_CONTROL_TYPE_DOCUMENT => ViewKindTag::WebView,
        UIA_CONTROL_TYPE_WINDOW => ViewKindTag::Root,
        UIA_CONTROL_TYPE_GROUP | UIA_CONTROL_TYPE_PANE | UIA_CONTROL_TYPE_CUSTOM => {
            ViewKindTag::View
        }
        0 => ViewKindTag::Unknown,
        _ => ViewKindTag::View,
    }
}

/// Returns `true` when an `AutomationId` matches a `PrivacyLevel::MaskSubtree` sensitive marker.
pub fn is_sensitive_automation_id(automation_id: Option<&str>) -> bool {
    automation_id
        .and_then(PrivacyLevel::from_marker)
        .is_some_and(|lvl| lvl == PrivacyLevel::MaskSubtree)
}

#[cfg(all(target_os = "windows", feature = "windows-uia"))]
pub use imp::WindowsUiaProbe;

#[cfg(all(target_os = "windows", feature = "windows-uia"))]
mod imp {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use nsh_replay_protocol::{Insets, ViewKindTag, ViewportState};
    use windows::Win32::Foundation::{
        HWND, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationElement,
        IUIAutomationTreeWalker, UiaClientsAreListening,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetClientRect, GetWindowThreadProcessId,
        IsIconic, IsWindow, IsWindowVisible, WindowFromPoint,
    };
    use windows_core::{BOOL, HRESULT, Interface};

    use super::{
        DEFAULT_NSH_WINDOW_CLASSES, DEFAULT_UIA_TIMEOUT_MS, classify_uia_control_type,
        is_sensitive_automation_id, logical_point_to_physical_screen_px,
        parse_uia_surface_automation_id, physical_px_rect_to_logical_points,
    };
    use crate::probe::{
        PlatformProbe, ProbeCapabilities, ProbeError, ProbeHit, ProbeNode, ProbeRequest, SurfaceId,
        SurfaceSnapshot,
    };

    const MAX_CONCURRENT_MTA_WORKERS: usize = 4;
    const MAX_ROOT_DISCOVERY_NODES: usize = 256;
    const MAX_HIT_ANCESTOR_DEPTH: usize = 16;
    const MODAL_OCCLUSION_Z_BASE: u32 = 10_000;

    /// Windows MTA on-demand `IUIAutomation` probe (`#[cfg(all(target_os = "windows", feature = "windows-uia"))]`).
    ///
    /// Executes every COM / UIA call on a dedicated background MTA worker thread with strict
    /// wall-clock timeout and immediate LIFO teardown before `CoUninitialize()`.
    #[derive(Debug, Clone)]
    pub struct WindowsUiaProbe {
        window_classes: Vec<String>,
        hit_timeout_ms: u64,
        require_first_frame_ready: bool,
        ready_surfaces: Arc<Mutex<BTreeSet<SurfaceId>>>,
        /// Lightweight cache of `surface_id -> HWND` integer handles only (NEVER holds COM objects).
        surface_hwnds: Arc<Mutex<BTreeMap<SurfaceId, isize>>>,
        active_workers: Arc<AtomicUsize>,
        active_uia_clients: Arc<AtomicUsize>,
        max_concurrent_workers: usize,
    }

    impl Default for WindowsUiaProbe {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WindowsUiaProbe {
        /// Creates a new `WindowsUiaProbe` scanning standard NSH window classes
        /// (`NshWindow`, `NshPopup`) with a 250 ms default hit-test budget.
        pub fn new() -> Self {
            Self {
                window_classes: DEFAULT_NSH_WINDOW_CLASSES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                hit_timeout_ms: DEFAULT_UIA_TIMEOUT_MS,
                require_first_frame_ready: false,
                ready_surfaces: Arc::new(Mutex::new(BTreeSet::new())),
                surface_hwnds: Arc::new(Mutex::new(BTreeMap::new())),
                active_workers: Arc::new(AtomicUsize::new(0)),
                active_uia_clients: Arc::new(AtomicUsize::new(0)),
                max_concurrent_workers: MAX_CONCURRENT_MTA_WORKERS,
            }
        }

        /// Overrides the Win32 window class names accepted during `EnumWindows` discovery
        /// (useful for injecting test window class names in real-window integration tests).
        pub fn with_window_classes<I, S>(mut self, classes: I) -> Self
        where
            I: IntoIterator<Item = S>,
            S: Into<String>,
        {
            self.window_classes = classes.into_iter().map(Into::into).collect();
            self
        }

        /// Sets the timeout budget (ms) used by `probe_hit`.
        pub fn with_hit_timeout_ms(mut self, timeout_ms: u64) -> Self {
            self.hit_timeout_ms = timeout_ms;
            self
        }

        /// Enables or disables the first-frame rAF readiness gate.
        ///
        /// When enabled, `request_snapshot` and `probe_hit` refuse to initialize COM/UIA and
        /// return `Err(ProbeError::HostUnavailable)` until `mark_surface_first_frame_ready(id)`
        /// has been called after the surface's first rendered animation frame.
        pub fn with_first_frame_gate(mut self, require_first_frame_ready: bool) -> Self {
            self.require_first_frame_ready = require_first_frame_ready;
            self
        }

        /// Marks `surface_id` as having completed at least one rendered animation frame.
        pub fn mark_surface_first_frame_ready(&self, surface_id: SurfaceId) {
            if let Ok(mut guard) = self.ready_surfaces.lock() {
                guard.insert(surface_id);
            }
        }

        /// Clears first-frame readiness and any cached `HWND` for a closed/unmounted `surface_id`.
        pub fn clear_surface_ready(&self, surface_id: SurfaceId) {
            if let Ok(mut guard) = self.ready_surfaces.lock() {
                guard.remove(&surface_id);
            }
            if let Ok(mut hwnds) = self.surface_hwnds.lock() {
                hwnds.remove(&surface_id);
            }
        }

        /// Returns `true` if `surface_id` passes the first-frame readiness gate.
        pub fn is_surface_ready(&self, surface_id: SurfaceId) -> bool {
            if !self.require_first_frame_ready {
                return true;
            }
            self.ready_surfaces
                .lock()
                .map(|g| g.contains(&surface_id))
                .unwrap_or(false)
        }

        /// Queries Win32 `UiaClientsAreListening()` to verify zero idle UIA listener overhead.
        pub fn uia_clients_are_listening() -> bool {
            unsafe { UiaClientsAreListening().as_bool() }
        }

        /// Number of live on-demand `IUIAutomation` COM client instances owned by this probe
        /// (MUST always be `0` when idle).
        pub fn active_uia_client_count(&self) -> usize {
            self.active_uia_clients.load(Ordering::SeqCst)
        }

        /// Number of active background MTA worker threads owned by this probe
        /// (MUST always be `0` when idle).
        pub fn active_worker_count(&self) -> usize {
            self.active_workers.load(Ordering::SeqCst)
        }

        fn cached_hwnd(&self, surface_id: SurfaceId) -> Option<HWND> {
            self.surface_hwnds
                .lock()
                .ok()
                .and_then(|m| m.get(&surface_id).copied())
                .map(|raw| HWND(raw as *mut c_void))
        }

        fn remember_hwnd(&self, surface_id: SurfaceId, hwnd: HWND) {
            if let Ok(mut m) = self.surface_hwnds.lock() {
                m.insert(surface_id, hwnd.0 as isize);
            }
        }
    }

    impl PlatformProbe for WindowsUiaProbe {
        fn platform_name(&self) -> &'static str {
            "windows-mta-uia"
        }

        fn capabilities(&self) -> ProbeCapabilities {
            ProbeCapabilities {
                read_only_tree: true,
                hit_test: true,
                insets: false,
                scroll_state: false,
                runs_on_main_thread: false,
                background_mta_only: true,
            }
        }

        fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
            if !self.is_surface_ready(req.surface_id) {
                return Err(ProbeError::HostUnavailable);
            }
            let timeout_ms = req.budget.timeout_ms;
            let classes = self.window_classes.clone();
            let cached_raw = self.cached_hwnd(req.surface_id).map(|h| h.0 as isize);
            let active_clients = Arc::clone(&self.active_uia_clients);

            let (snapshot, matched_hwnd_raw) = run_in_mta_with_timeout(
                Arc::clone(&self.active_workers),
                self.max_concurrent_workers,
                timeout_ms,
                format!("nsh-win-uia-s{}", req.surface_id),
                move |started, deadline, cancel| {
                    capture_surface_snapshot_mta(
                        &req,
                        &classes,
                        cached_raw,
                        &active_clients,
                        started,
                        deadline,
                        cancel,
                    )
                },
            )?;

            self.remember_hwnd(snapshot.surface_id, HWND(matched_hwnd_raw as *mut c_void));
            Ok(snapshot)
        }

        fn probe_hit(
            &self,
            surface_id: SurfaceId,
            _epoch: u32,
            x: f32,
            y: f32,
        ) -> Result<Option<ProbeHit>, ProbeError> {
            if !self.is_surface_ready(surface_id) {
                return Err(ProbeError::HostUnavailable);
            }
            let timeout_ms = self.hit_timeout_ms;
            let classes = self.window_classes.clone();
            let cached_raw = self.cached_hwnd(surface_id).map(|h| h.0 as isize);
            let active_clients = Arc::clone(&self.active_uia_clients);

            let (hit, matched_hwnd_raw) = run_in_mta_with_timeout(
                Arc::clone(&self.active_workers),
                self.max_concurrent_workers,
                timeout_ms,
                format!("nsh-win-uia-hit-s{surface_id}"),
                move |_started, deadline, cancel| {
                    probe_hit_mta(
                        surface_id,
                        [x, y],
                        &classes,
                        cached_raw,
                        &active_clients,
                        BudgetContext {
                            timeout_ms,
                            deadline,
                            cancel,
                        },
                    )
                },
            )?;

            self.remember_hwnd(surface_id, HWND(matched_hwnd_raw as *mut c_void));
            Ok(hit)
        }
    }

    /// RAII COM MTA guard.
    ///
    /// Calls `CoUninitialize()` on drop ONLY when `CoInitializeEx(None, COINIT_MULTITHREADED)`
    /// returned an `Ok` HRESULT (`S_OK` or `S_FALSE`). Never calls `CoUninitialize()` on
    /// `RPC_E_CHANGED_MODE` or any other error HRESULT.
    pub(super) struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        pub(super) fn from_hresult(hr: HRESULT) -> Result<Self, ProbeError> {
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Critical COM rule: NEVER call CoUninitialize on RPC_E_CHANGED_MODE, and
                // NEVER execute UIA on an STA thread.
                Err(ProbeError::Backend(
                    "COM apartment already initialized in non-MTA mode (RPC_E_CHANGED_MODE)"
                        .to_string(),
                ))
            } else {
                Err(ProbeError::Backend(format!(
                    "CoInitializeEx(COINIT_MULTITHREADED) failed: 0x{:08x}",
                    hr.0 as u32
                )))
            }
        }

        pub(super) fn enter_mta() -> Result<Self, ProbeError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            Self::from_hresult(hr)
        }

        #[cfg(test)]
        pub(super) fn will_uninitialize(&self) -> bool {
            self.should_uninit
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct WorkerSlotGuard(Arc<AtomicUsize>);

    impl Drop for WorkerSlotGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn try_acquire_worker_slot(
        counter: &Arc<AtomicUsize>,
        max_workers: usize,
    ) -> Result<WorkerSlotGuard, ProbeError> {
        let mut current = counter.load(Ordering::SeqCst);
        loop {
            if current >= max_workers {
                return Err(ProbeError::Backend(format!(
                    "windows UIA MTA worker limit ({max_workers}) reached"
                )));
            }
            match counter.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(WorkerSlotGuard(Arc::clone(counter))),
                Err(observed) => current = observed,
            }
        }
    }

    fn run_in_mta_with_timeout<T, F>(
        active_workers: Arc<AtomicUsize>,
        max_workers: usize,
        timeout_ms: u64,
        thread_name: String,
        work: F,
    ) -> Result<T, ProbeError>
    where
        T: Send + 'static,
        F: FnOnce(Instant, Instant, &AtomicBool) -> Result<T, ProbeError> + Send + 'static,
    {
        if timeout_ms == 0 {
            return Err(ProbeError::Timeout(0));
        }
        let slot_guard = try_acquire_worker_slot(&active_workers, max_workers)?;
        let started = Instant::now();
        let budget = Duration::from_millis(timeout_ms);
        let deadline = started + budget;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let (tx, rx) = crossbeam_channel::bounded::<Result<T, ProbeError>>(1);

        let handle = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let _slot = slot_guard;
                // Inner block guarantees every COM object created inside `work` drops BEFORE
                // `_com_guard` drops and invokes `CoUninitialize()`, and BEFORE sending `res`.
                let res = {
                    let _com_guard = match ComMtaGuard::enter_mta() {
                        Ok(g) => g,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    };
                    work(started, deadline, &cancel_worker)
                };
                let _ = tx.send(res);
            })
            .map_err(|e| ProbeError::Backend(format!("failed to spawn MTA UIA worker: {e}")))?;

        match rx.recv_timeout(budget) {
            Ok(res) => {
                // Ensure the worker thread (and its slot guard) has completely exited before return.
                let _ = handle.join();
                res
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                cancel.store(true, Ordering::SeqCst);
                Err(ProbeError::Timeout(timeout_ms))
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err(ProbeError::Backend(
                    "windows UIA MTA worker terminated unexpectedly".to_string(),
                ))
            }
        }
    }

    #[derive(Clone, Copy)]
    struct BudgetContext<'a> {
        timeout_ms: u64,
        deadline: Instant,
        cancel: &'a AtomicBool,
    }

    impl BudgetContext<'_> {
        #[inline]
        fn check(&self) -> Result<(), ProbeError> {
            if self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline {
                Err(ProbeError::Timeout(self.timeout_ms))
            } else {
                Ok(())
            }
        }
    }

    /// Scoped on-demand `IUIAutomation` COM client that guarantees immediate `Drop` and
    /// decrements `active_clients` strictly BEFORE `ComMtaGuard::drop` runs `CoUninitialize()`.
    struct OnDemandUiaClient {
        automation: Option<IUIAutomation>,
        active_clients: Arc<AtomicUsize>,
    }

    impl OnDemandUiaClient {
        /// Creates a fresh, per-request `IUIAutomation` instance (NEVER cached, zero EventHandlers).
        fn create(timeout_ms: u64, active_clients: &Arc<AtomicUsize>) -> Result<Self, ProbeError> {
            let automation: IUIAutomation =
                unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
                    |e| ProbeError::Backend(format!("CoCreateInstance(CUIAutomation) failed: {e}")),
                )?;

            // If IUIAutomation2 is supported, cap cross-thread COM connection/transaction wait
            // so a hung UI thread cannot pin the background MTA worker beyond the budget.
            let uia_timeout = timeout_ms.clamp(50, 5_000) as u32;
            if let Ok(auto2) = automation.cast::<IUIAutomation2>() {
                let _ = unsafe { auto2.SetConnectionTimeout(uia_timeout) };
                let _ = unsafe { auto2.SetTransactionTimeout(uia_timeout) };
                drop(auto2);
            }
            active_clients.fetch_add(1, Ordering::SeqCst);
            Ok(Self {
                automation: Some(automation),
                active_clients: Arc::clone(active_clients),
            })
        }

        fn as_uia(&self) -> &IUIAutomation {
            self.automation
                .as_ref()
                .expect("OnDemandUiaClient live until drop")
        }
    }

    impl Drop for OnDemandUiaClient {
        fn drop(&mut self) {
            // Explicitly drop the COM interface pointer before decrementing the counter.
            drop(self.automation.take());
            self.active_clients.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct WindowMetrics {
        client_origin_px: [f32; 2],
        scale_factor: f32,
        viewport_w: f32,
        viewport_h: f32,
    }

    fn read_window_metrics(hwnd: HWND) -> Result<WindowMetrics, ProbeError> {
        let mut origin = POINT { x: 0, y: 0 };
        if !unsafe { ClientToScreen(hwnd, &mut origin).as_bool() } {
            return Err(ProbeError::HostUnavailable);
        }
        let mut client = RECT::default();
        unsafe { GetClientRect(hwnd, &mut client) }.map_err(|_| ProbeError::HostUnavailable)?;
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale_factor = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let viewport_w = (client.right - client.left).max(0) as f32 / scale_factor;
        let viewport_h = (client.bottom - client.top).max(0) as f32 / scale_factor;
        Ok(WindowMetrics {
            client_origin_px: [origin.x as f32, origin.y as f32],
            scale_factor,
            viewport_w,
            viewport_h,
        })
    }

    fn window_class_name(hwnd: HWND) -> Option<String> {
        let mut buf = [0u16; 256];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn is_valid_owned_window(hwnd: HWND, current_pid: u32, allowed_classes: &[String]) -> bool {
        if hwnd.0.is_null() {
            return false;
        }
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return false;
        }
        if unsafe { IsIconic(hwnd).as_bool() } {
            return false;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != current_pid {
            return false;
        }
        if !allowed_classes.is_empty() {
            let Some(class_name) = window_class_name(hwnd) else {
                return false;
            };
            if !allowed_classes.iter().any(|c| c == &class_name) {
                return false;
            }
        }
        let mut rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
            return false;
        }
        (rect.right - rect.left) > 0 && (rect.bottom - rect.top) > 0
    }

    struct EnumCollector<'a> {
        current_pid: u32,
        allowed_classes: &'a [String],
        windows: Vec<HWND>,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let collector = unsafe { &mut *(lparam.0 as *mut EnumCollector<'_>) };
        if is_valid_owned_window(hwnd, collector.current_pid, collector.allowed_classes) {
            collector.windows.push(hwnd);
        }
        BOOL(1)
    }

    /// Enumerates visible, non-iconic, non-empty windows owned by the current process whose
    /// class name matches `allowed_classes`, in top-to-bottom Z-order.
    fn enumerate_candidate_windows(current_pid: u32, allowed_classes: &[String]) -> Vec<HWND> {
        let mut collector = EnumCollector {
            current_pid,
            allowed_classes,
            windows: Vec::new(),
        };
        let lparam = LPARAM((&mut collector as *mut EnumCollector<'_>) as isize);
        let _ = unsafe { EnumWindows(Some(enum_windows_proc), lparam) };
        collector.windows
    }

    /// Reads `UIA_IsPasswordPropertyId` first. NEVER reads `ValuePattern`, `TextPattern`,
    /// `CurrentName`, or text length!
    fn element_is_password(elem: &IUIAutomationElement) -> bool {
        unsafe { elem.CurrentIsPassword() }
            .map(|b| b.as_bool())
            .unwrap_or(false)
    }

    /// Reads static `UIA_AutomationIdPropertyId` (never reads `Name` or `Value`).
    fn element_automation_id(elem: &IUIAutomationElement) -> Option<String> {
        let bstr = unsafe { elem.CurrentAutomationId() }.ok()?;
        let s = bstr.to_string();
        if s.is_empty() { None } else { Some(s) }
    }

    fn element_bounding_rect_logical(
        elem: &IUIAutomationElement,
        metrics: &WindowMetrics,
    ) -> [f32; 4] {
        match unsafe { elem.CurrentBoundingRectangle() } {
            Ok(rect) => physical_px_rect_to_logical_points(
                [
                    rect.left as f32,
                    rect.top as f32,
                    rect.right as f32,
                    rect.bottom as f32,
                ],
                metrics.client_origin_px,
                metrics.scale_factor,
            ),
            Err(_) => [0.0, 0.0, 0.0, 0.0],
        }
    }

    fn find_surface_root_in_window(
        walker: &IUIAutomationTreeWalker,
        window_elem: IUIAutomationElement,
        expected_surface_id: SurfaceId,
        expected_marker: &str,
        max_depth: usize,
        budget: BudgetContext<'_>,
    ) -> Result<Option<IUIAutomationElement>, ProbeError> {
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((window_elem, 0));
        let mut visited = 0usize;

        while let Some((elem, depth)) = queue.pop_front() {
            budget.check()?;
            visited += 1;
            if visited > MAX_ROOT_DISCOVERY_NODES {
                break;
            }

            // Redline 4: Always check IsPassword BEFORE inspecting further or descending.
            if element_is_password(&elem) {
                continue;
            }
            if let Some(aid) = element_automation_id(&elem) {
                if aid.trim() == expected_marker
                    && parse_uia_surface_automation_id(&aid) == Some(expected_surface_id)
                {
                    return Ok(Some(elem));
                }
                if is_sensitive_automation_id(Some(&aid)) {
                    // Never descend into sensitive subtrees during root discovery.
                    continue;
                }
            }

            if depth >= max_depth {
                continue;
            }

            let mut child_opt = unsafe { walker.GetFirstChildElement(&elem) }.ok();
            while let Some(child) = child_opt {
                budget.check()?;
                let next_opt = unsafe { walker.GetNextSiblingElement(&child) }.ok();
                queue.push_back((child, depth + 1));
                child_opt = next_opt;
            }
        }
        Ok(None)
    }

    struct SurfaceDiscoveryTarget<'a> {
        surface_id: SurfaceId,
        root_marker: &'a str,
        allowed_classes: &'a [String],
        cached_hwnd_raw: Option<isize>,
        max_depth: usize,
    }

    fn locate_surface_window_and_root(
        automation: &IUIAutomation,
        walker: &IUIAutomationTreeWalker,
        target: &SurfaceDiscoveryTarget<'_>,
        budget: BudgetContext<'_>,
    ) -> Result<(HWND, IUIAutomationElement), ProbeError> {
        let current_pid = unsafe { GetCurrentProcessId() };
        let mut candidates = enumerate_candidate_windows(current_pid, target.allowed_classes);

        // Fast-path: prioritize previously matched HWND if still valid/visible/owned.
        if let Some(raw) = target.cached_hwnd_raw {
            let cached = HWND(raw as *mut c_void);
            if let Some(pos) = candidates.iter().position(|&h| h == cached) {
                candidates.swap(0, pos);
            }
        }

        for hwnd in candidates {
            budget.check()?;
            if !is_valid_owned_window(hwnd, current_pid, target.allowed_classes) {
                continue;
            }
            let Ok(win_elem) = (unsafe { automation.ElementFromHandle(hwnd) }) else {
                continue;
            };
            if let Some(root_elem) = find_surface_root_in_window(
                walker,
                win_elem,
                target.surface_id,
                target.root_marker,
                target.max_depth,
                budget,
            )? {
                return Ok((hwnd, root_elem));
            }
        }

        Err(ProbeError::SurfaceNotFound(target.root_marker.to_string()))
    }

    fn capture_surface_snapshot_mta(
        req: &ProbeRequest,
        allowed_classes: &[String],
        cached_hwnd_raw: Option<isize>,
        active_clients: &Arc<AtomicUsize>,
        started: Instant,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<(SurfaceSnapshot, isize), ProbeError> {
        let budget = BudgetContext {
            timeout_ms: req.budget.timeout_ms,
            deadline,
            cancel,
        };
        budget.check()?;

        let uia_client = OnDemandUiaClient::create(budget.timeout_ms, active_clients)?;
        let walker = unsafe { uia_client.as_uia().ControlViewWalker() }.map_err(|e| {
            ProbeError::Backend(format!("IUIAutomation::ControlViewWalker failed: {e}"))
        })?;

        let target = SurfaceDiscoveryTarget {
            surface_id: req.surface_id,
            root_marker: &req.root_marker,
            allowed_classes,
            cached_hwnd_raw,
            max_depth: req.budget.max_depth.max(4),
        };
        let (hwnd, root_elem) =
            locate_surface_window_and_root(uia_client.as_uia(), &walker, &target, budget)?;

        let metrics = read_window_metrics(hwnd)?;
        let mut nodes: Vec<ProbeNode> = Vec::new();
        let mut partial = false;
        let mut partial_reason: Option<String> = None;

        if req.budget.max_nodes == 0 {
            partial = true;
            partial_reason = Some("max_nodes budget (0) reached".to_string());
        } else {
            let mut stack: Vec<(IUIAutomationElement, Option<u32>, usize)> =
                vec![(root_elem, None, 0)];
            let mut next_local_id = 1u32;

            while let Some((elem, parent_id, depth)) = stack.pop() {
                budget.check()?;
                if nodes.len() >= req.budget.max_nodes {
                    partial = true;
                    partial_reason = Some(format!(
                        "max_nodes budget ({}) reached",
                        req.budget.max_nodes
                    ));
                    break;
                }

                // Redline 4: ALWAYS inspect UIA_IsPasswordPropertyId FIRST.
                // NEVER invoke ValuePattern, TextPattern, CurrentName, or read text length!
                let is_password = element_is_password(&elem);
                let raw_identifier = element_automation_id(&elem);
                let is_secure_input =
                    is_password || is_sensitive_automation_id(raw_identifier.as_deref());

                let kind = if depth == 0 && !is_secure_input {
                    ViewKindTag::Root
                } else if is_password {
                    ViewKindTag::Input
                } else {
                    let ctrl_type = unsafe { elem.CurrentControlType() }
                        .map(|ct| ct.0)
                        .unwrap_or(0);
                    classify_uia_control_type(ctrl_type, false)
                };

                let frame = element_bounding_rect_logical(&elem, &metrics);
                let hidden = unsafe { elem.CurrentIsOffscreen() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                let clips_to_bounds = matches!(
                    kind,
                    ViewKindTag::Root | ViewKindTag::Scroll | ViewKindTag::Input
                );

                let local_id = next_local_id;
                next_local_id += 1;
                let z_order = nodes.len() as u32;

                nodes.push(ProbeNode {
                    native_local_id: local_id,
                    parent_native_id: parent_id,
                    linked_node_id: None,
                    kind,
                    raw_identifier,
                    is_secure_input,
                    frame,
                    hidden,
                    alpha: if hidden { 0.0 } else { 1.0 },
                    clips_to_bounds,
                    z_order,
                });

                // Redline 4: NEVER descend into password or MaskSubtree children!
                if is_secure_input || depth >= req.budget.max_depth {
                    continue;
                }

                let mut children: Vec<IUIAutomationElement> = Vec::new();
                let mut child_opt = unsafe { walker.GetFirstChildElement(&elem) }.ok();
                while let Some(child) = child_opt {
                    budget.check()?;
                    let next_opt = unsafe { walker.GetNextSiblingElement(&child) }.ok();
                    children.push(child);
                    if children.len() + nodes.len() > req.budget.max_nodes {
                        // Enough children queued to hit max_nodes; avoid wasting COM IPC.
                        break;
                    }
                    child_opt = next_opt;
                }
                for child in children.into_iter().rev() {
                    stack.push((child, Some(local_id), depth + 1));
                }
            }
            // Explicit LIFO drop of remaining stack elements before walker & automation.
            drop(stack);
        }

        // Explicit LIFO teardown of COM objects before returning to `ComMtaGuard::drop`.
        drop(walker);
        drop(uia_client);

        Ok((
            SurfaceSnapshot {
                surface_id: req.surface_id,
                epoch: req.epoch,
                viewport: ViewportState {
                    w: metrics.viewport_w,
                    h: metrics.viewport_h,
                    insets: Insets::default(),
                    scale_factor: metrics.scale_factor,
                },
                nodes,
                partial,
                partial_reason,
                elapsed_us: started.elapsed().as_micros() as u64,
            },
            hwnd.0 as isize,
        ))
    }

    fn resolve_top_level_hwnd_for_element(
        walker: &IUIAutomationTreeWalker,
        elem: &IUIAutomationElement,
        screen_pt: POINT,
    ) -> Option<HWND> {
        let mut cur = Some(elem.clone());
        for _ in 0..MAX_HIT_ANCESTOR_DEPTH {
            let Some(node) = cur.take() else {
                break;
            };
            if let Ok(hwnd) = unsafe { node.CurrentNativeWindowHandle() }
                && !hwnd.0.is_null()
            {
                let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
                return Some(if root.0.is_null() { hwnd } else { root });
            }
            cur = unsafe { walker.GetParentElement(&node) }.ok();
        }
        let wnd = unsafe { WindowFromPoint(screen_pt) };
        if wnd.0.is_null() {
            return None;
        }
        let root = unsafe { GetAncestor(wnd, GA_ROOT) };
        Some(if root.0.is_null() { wnd } else { root })
    }

    fn fnv1a32_hit_id(hwnd: HWND, id: Option<&str>, ctrl_type: i32, frame: [f32; 4]) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                h ^= b as u32;
                h = h.wrapping_mul(0x0100_0193);
            }
        };
        mix(&(hwnd.0 as usize).to_le_bytes());
        mix(&ctrl_type.to_le_bytes());
        if let Some(s) = id {
            mix(s.as_bytes());
        }
        for v in frame {
            mix(&v.round().to_bits().to_le_bytes());
        }
        if h == 0 { 1 } else { h }
    }

    fn probe_hit_mta(
        surface_id: SurfaceId,
        xy: [f32; 2],
        allowed_classes: &[String],
        cached_hwnd_raw: Option<isize>,
        active_clients: &Arc<AtomicUsize>,
        budget: BudgetContext<'_>,
    ) -> Result<(Option<ProbeHit>, isize), ProbeError> {
        budget.check()?;

        let current_pid = unsafe { GetCurrentProcessId() };
        let uia_client = OnDemandUiaClient::create(budget.timeout_ms, active_clients)?;
        let walker = unsafe { uia_client.as_uia().ControlViewWalker() }.map_err(|e| {
            ProbeError::Backend(format!("IUIAutomation::ControlViewWalker failed: {e}"))
        })?;

        // Resolve target surface HWND: validate cached HWND first, otherwise discover via UIA.
        let target_hwnd = if let Some(raw) = cached_hwnd_raw
            && is_valid_owned_window(HWND(raw as *mut c_void), current_pid, allowed_classes)
        {
            HWND(raw as *mut c_void)
        } else {
            let marker = format!("nsh-surface:{surface_id}");
            let target = SurfaceDiscoveryTarget {
                surface_id,
                root_marker: &marker,
                allowed_classes,
                cached_hwnd_raw,
                max_depth: 8,
            };
            let (hwnd, root_elem) =
                locate_surface_window_and_root(uia_client.as_uia(), &walker, &target, budget)?;
            drop(root_elem);
            hwnd
        };

        budget.check()?;
        let metrics = read_window_metrics(target_hwnd)?;
        let [sx, sy] =
            logical_point_to_physical_screen_px(xy, metrics.client_origin_px, metrics.scale_factor);
        let screen_pt = POINT { x: sx, y: sy };

        let hit_elem = match unsafe { uia_client.as_uia().ElementFromPoint(screen_pt) } {
            Ok(el) => el,
            Err(_) => {
                drop(walker);
                drop(uia_client);
                return Ok((None, target_hwnd.0 as isize));
            }
        };

        budget.check()?;

        // Verify process ownership so foreign desktop windows are never exposed.
        let hit_pid = unsafe { hit_elem.CurrentProcessId() }.unwrap_or(0) as u32;
        if hit_pid != current_pid {
            drop(hit_elem);
            drop(walker);
            drop(uia_client);
            return Ok((None, target_hwnd.0 as isize));
        }

        let Some(top_hwnd) = resolve_top_level_hwnd_for_element(&walker, &hit_elem, screen_pt)
        else {
            drop(hit_elem);
            drop(walker);
            drop(uia_client);
            return Ok((None, target_hwnd.0 as isize));
        };

        let mut top_pid = 0u32;
        unsafe { GetWindowThreadProcessId(top_hwnd, Some(&mut top_pid)) };
        if top_pid != current_pid {
            drop(hit_elem);
            drop(walker);
            drop(uia_client);
            return Ok((None, target_hwnd.0 as isize));
        }

        // Redline 4 & 5: Check IsPassword and sensitive markers along the hit element and its
        // ancestors within the same top-level window; snap interior hits to the outermost
        // secure/masked container without ever reading Name, ValuePattern, or TextPattern.
        let mut effective_elem = hit_elem.clone();
        let mut effective_is_secure = false;
        let mut effective_id: Option<String> = None;
        let mut depth_from_top = 0u32;

        let mut cur = Some(hit_elem);
        for step in 0..MAX_HIT_ANCESTOR_DEPTH {
            budget.check()?;
            let Some(node) = cur.take() else {
                break;
            };
            let node_pid = unsafe { node.CurrentProcessId() }.unwrap_or(0) as u32;
            if node_pid != current_pid {
                break;
            }
            let is_pwd = element_is_password(&node);
            let aid = element_automation_id(&node);
            let is_sensitive = is_pwd || is_sensitive_automation_id(aid.as_deref());

            if step == 0 {
                effective_id = aid.clone();
            }
            if is_sensitive {
                effective_elem = node.clone();
                effective_is_secure = true;
                effective_id = if is_sensitive_automation_id(aid.as_deref()) {
                    aid
                } else {
                    Some("nsh-replay:mask-subtree".to_string())
                };
            }

            // Stop climbing once we reach the top-level window element itself.
            if let Ok(nh) = unsafe { node.CurrentNativeWindowHandle() }
                && nh == top_hwnd
            {
                depth_from_top = step as u32;
                break;
            }
            depth_from_top = (step + 1) as u32;
            cur = unsafe { walker.GetParentElement(&node) }.ok();
        }
        drop(cur);

        let frame = element_bounding_rect_logical(&effective_elem, &metrics);
        let ctrl_type = if effective_is_secure {
            super::UIA_CONTROL_TYPE_EDIT
        } else {
            unsafe { effective_elem.CurrentControlType() }
                .map(|ct| ct.0)
                .unwrap_or(0)
        };
        let raw_identifier = if effective_is_secure {
            effective_id.or_else(|| Some("nsh-replay:mask-subtree".to_string()))
        } else {
            effective_id
        };
        let native_local_id = fnv1a32_hit_id(top_hwnd, raw_identifier.as_deref(), ctrl_type, frame);

        // Distinguish modal/floating popup occlusion (`top_hwnd != target_hwnd`) via elevated z_order.
        let z_order = if top_hwnd != target_hwnd {
            MODAL_OCCLUSION_Z_BASE.saturating_add(depth_from_top)
        } else {
            depth_from_top
        };

        // Explicit LIFO COM teardown before `ComMtaGuard::drop`.
        drop(effective_elem);
        drop(walker);
        drop(uia_client);

        Ok((
            Some(ProbeHit {
                native_local_id,
                raw_identifier,
                frame,
                z_order,
            }),
            target_hwnd.0 as isize,
        ))
    }

    #[cfg(test)]
    mod tests {
        use std::ffi::c_void;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        use nsh_replay_protocol::{PrivacyLevel, PrivacyPolicy, ViewKindTag};
        use windows::Win32::Foundation::{
            HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
        };
        use windows::Win32::Graphics::Gdi::UpdateWindow;
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::System::Variant::VARIANT;
        use windows::Win32::UI::Accessibility::{
            IRawElementProviderSimple, IRawElementProviderSimple_Impl, ProviderOptions,
            ProviderOptions_OverrideProvider, ProviderOptions_ServerSideProvider,
            UIA_AutomationIdPropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UiaClientsAreListening,
            UiaHostProviderFromHwnd, UiaReturnRawElementProvider, UiaRootObjectId,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            BS_PUSHBUTTON, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, GWLP_WNDPROC,
            GetMessageW, GetWindowLongPtrW, HWND_TOPMOST, MSG, PostMessageW, PostQuitMessage,
            RegisterClassW, SW_MINIMIZE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
            WM_CLOSE, WM_DESTROY, WM_GETOBJECT, WNDCLASSW, WNDPROC, WS_BORDER, WS_CHILD,
            WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_POPUP,
            WS_VISIBLE,
        };
        use windows_core::{BSTR, Error, IUnknown, PCWSTR, implement};

        use super::{ComMtaGuard, MODAL_OCCLUSION_Z_BASE, WindowsUiaProbe};
        use crate::probe::{
            PlatformProbe, ProbeBudget, ProbeDriver, ProbeError, ProbeRequest,
            redact_probe_snapshot,
        };

        /// Serializes real-window UIA integration tests so desktop screen coordinates and
        /// `UiaClientsAreListening()` assertions never collide across parallel test threads.
        static UIA_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        static CLASS_SEQ: AtomicU32 = AtomicU32::new(1);

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        /// Minimal UIA server-side override provider that injects ONLY `UIA_AutomationIdPropertyId`
        /// onto a real Win32 HWND while delegating every other property (`IsPassword`, `ControlType`,
        /// `BoundingRectangle`, child controls, `ElementFromPoint`) to Windows' native HWND proxy!
        #[implement(IRawElementProviderSimple)]
        struct OverrideAutomationIdProvider {
            hwnd: HWND,
            automation_id: String,
        }

        impl IRawElementProviderSimple_Impl for OverrideAutomationIdProvider_Impl {
            fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
                Ok(ProviderOptions(
                    ProviderOptions_ServerSideProvider.0 | ProviderOptions_OverrideProvider.0,
                ))
            }

            fn GetPatternProvider(
                &self,
                _patternid: UIA_PATTERN_ID,
            ) -> windows::core::Result<IUnknown> {
                Err(Error::empty())
            }

            fn GetPropertyValue(
                &self,
                propertyid: UIA_PROPERTY_ID,
            ) -> windows::core::Result<VARIANT> {
                if propertyid == UIA_AutomationIdPropertyId {
                    Ok(VARIANT::from(BSTR::from(self.automation_id.as_str())))
                } else {
                    Ok(VARIANT::default())
                }
            }

            fn HostRawElementProvider(&self) -> windows::core::Result<IRawElementProviderSimple> {
                unsafe { UiaHostProviderFromHwnd(self.hwnd) }
            }
        }

        struct TopWindowUserData {
            automation_id: String,
            getobject_delay_ms: Arc<AtomicU64>,
            getobject_count: Arc<AtomicUsize>,
        }

        struct ChildSubclassData {
            automation_id: String,
            orig_proc: WNDPROC,
        }

        unsafe extern "system" fn test_top_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_GETOBJECT && lparam.0 as i32 == UiaRootObjectId {
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TopWindowUserData;
                if !ptr.is_null() {
                    let data = unsafe { &*ptr };
                    data.getobject_count.fetch_add(1, Ordering::SeqCst);
                    let delay = data.getobject_delay_ms.load(Ordering::Relaxed);
                    if delay > 0 {
                        std::thread::sleep(Duration::from_millis(delay));
                    }
                    let provider: IRawElementProviderSimple = OverrideAutomationIdProvider {
                        hwnd,
                        automation_id: data.automation_id.clone(),
                    }
                    .into();
                    return unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &provider) };
                }
            } else if msg == WM_CLOSE {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            } else if msg == WM_DESTROY {
                let ptr =
                    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut TopWindowUserData;
                if !ptr.is_null() {
                    unsafe { drop(Box::from_raw(ptr)) };
                }
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        unsafe extern "system" fn child_automation_id_subclass_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ChildSubclassData;
            if msg == WM_GETOBJECT && lparam.0 as i32 == UiaRootObjectId && !ptr.is_null() {
                let data = unsafe { &*ptr };
                let provider: IRawElementProviderSimple = OverrideAutomationIdProvider {
                    hwnd,
                    automation_id: data.automation_id.clone(),
                }
                .into();
                return unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &provider) };
            }
            if msg == WM_DESTROY && !ptr.is_null() {
                let orig = unsafe { (*ptr).orig_proc };
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                if let Some(orig_fn) = orig {
                    unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig_fn as usize as isize) };
                }
                let res = unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
                unsafe { drop(Box::from_raw(ptr)) };
                return res;
            }
            if !ptr.is_null() {
                let orig = unsafe { (*ptr).orig_proc };
                return unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        unsafe fn attach_child_automation_id(child_hwnd: HWND, automation_id: &str) {
            let orig_raw = unsafe {
                SetWindowLongPtrW(
                    child_hwnd,
                    GWLP_WNDPROC,
                    child_automation_id_subclass_proc as *const () as usize as isize,
                )
            };
            let orig_proc: WNDPROC = if orig_raw == 0 {
                None
            } else {
                Some(unsafe {
                    std::mem::transmute::<
                        usize,
                        unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
                    >(orig_raw as usize)
                })
            };
            let boxed = Box::new(ChildSubclassData {
                automation_id: automation_id.to_string(),
                orig_proc,
            });
            unsafe { SetWindowLongPtrW(child_hwnd, GWLP_USERDATA, Box::into_raw(boxed) as isize) };
        }

        /// Real Win32 top-level window running on its own dedicated STA UI message-pump thread.
        struct TestWin32Harness {
            class_name: String,
            hwnd_raw: isize,
            password_edit_raw: isize,
            button_raw: isize,
            getobject_delay_ms: Arc<AtomicU64>,
            getobject_count: Arc<AtomicUsize>,
            stop_animating: Arc<AtomicBool>,
            ui_thread: Option<std::thread::JoinHandle<()>>,
        }

        #[derive(Clone)]
        struct TestWindowSpec {
            surface_automation_id: String,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            popup: bool,
            with_controls: bool,
            initial_password: String,
            minimized: bool,
        }

        impl TestWin32Harness {
            fn spawn(spec: TestWindowSpec) -> Self {
                let seq = CLASS_SEQ.fetch_add(1, Ordering::SeqCst);
                let class_name = format!(
                    "{}_{}",
                    if spec.popup {
                        "NshTestPopup"
                    } else {
                        "NshTestWindow"
                    },
                    seq
                );
                let class_for_thread = class_name.clone();
                let delay = Arc::new(AtomicU64::new(0));
                let delay_for_thread = Arc::clone(&delay);
                let getobject_count = Arc::new(AtomicUsize::new(0));
                let getobject_count_for_thread = Arc::clone(&getobject_count);
                let stop_animating = Arc::new(AtomicBool::new(false));
                let (ready_tx, ready_rx) = crossbeam_channel::bounded::<(isize, isize, isize)>(1);

                let ui_thread = std::thread::Builder::new()
                    .name(format!("nsh-test-ui-{seq}"))
                    .spawn(move || {
                        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
                        let class_w = to_wide(&class_for_thread);
                        let wc = WNDCLASSW {
                            lpfnWndProc: Some(test_top_wnd_proc),
                            hInstance: hinst.into(),
                            lpszClassName: PCWSTR(class_w.as_ptr()),
                            ..Default::default()
                        };
                        let _ = unsafe { RegisterClassW(&wc) };

                        let title_w = to_wide("nsh-replay-win-test");
                        let style = if spec.popup {
                            WS_POPUP | WS_VISIBLE | WS_BORDER
                        } else {
                            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN
                        };
                        let ex_style = WS_EX_TOPMOST | WS_EX_NOACTIVATE;

                        let hwnd = unsafe {
                            CreateWindowExW(
                                ex_style,
                                PCWSTR(class_w.as_ptr()),
                                PCWSTR(title_w.as_ptr()),
                                style,
                                spec.x,
                                spec.y,
                                spec.w,
                                spec.h,
                                None,
                                None,
                                Some(hinst.into()),
                                None,
                            )
                        }
                        .expect("CreateWindowExW top window");

                        let user_data = Box::new(TopWindowUserData {
                            automation_id: spec.surface_automation_id.clone(),
                            getobject_delay_ms: delay_for_thread,
                            getobject_count: getobject_count_for_thread,
                        });
                        unsafe {
                            SetWindowLongPtrW(
                                hwnd,
                                GWLP_USERDATA,
                                Box::into_raw(user_data) as isize,
                            );
                        }

                        let mut pwd_raw = 0isize;
                        let mut btn_raw = 0isize;

                        if spec.with_controls {
                            // 1. Real Win32 Button ("send-btn")
                            let btn_cls = to_wide("BUTTON");
                            let btn_txt = to_wide("Send");
                            let btn = unsafe {
                                CreateWindowExW(
                                    Default::default(),
                                    PCWSTR(btn_cls.as_ptr()),
                                    PCWSTR(btn_txt.as_ptr()),
                                    WS_CHILD
                                        | WS_VISIBLE
                                        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                            BS_PUSHBUTTON as u32,
                                        ),
                                    20,
                                    20,
                                    120,
                                    40,
                                    Some(hwnd),
                                    None,
                                    Some(hinst.into()),
                                    None,
                                )
                            }
                            .expect("CreateWindowExW BUTTON");
                            unsafe { attach_child_automation_id(btn, "send-btn") };
                            btn_raw = btn.0 as isize;

                            // 2. Real Win32 ES_PASSWORD Edit ("password-input")
                            let edit_cls = to_wide("EDIT");
                            let edit_txt = to_wide(&spec.initial_password);
                            let pwd_edit = unsafe {
                                CreateWindowExW(
                                    Default::default(),
                                    PCWSTR(edit_cls.as_ptr()),
                                    PCWSTR(edit_txt.as_ptr()),
                                    WS_CHILD
                                        | WS_VISIBLE
                                        | WS_BORDER
                                        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                                            (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
                                        ),
                                    20,
                                    80,
                                    220,
                                    32,
                                    Some(hwnd),
                                    None,
                                    Some(hinst.into()),
                                    None,
                                )
                            }
                            .expect("CreateWindowExW ES_PASSWORD EDIT");
                            unsafe { attach_child_automation_id(pwd_edit, "password-input") };
                            pwd_raw = pwd_edit.0 as isize;

                            // 3. Real Win32 Static ("latest-reply")
                            let static_cls = to_wide("STATIC");
                            let static_txt = to_wide("Online");
                            let label = unsafe {
                                CreateWindowExW(
                                    Default::default(),
                                    PCWSTR(static_cls.as_ptr()),
                                    PCWSTR(static_txt.as_ptr()),
                                    WS_CHILD | WS_VISIBLE,
                                    20,
                                    130,
                                    200,
                                    28,
                                    Some(hwnd),
                                    None,
                                    Some(hinst.into()),
                                    None,
                                )
                            }
                            .expect("CreateWindowExW STATIC");
                            unsafe { attach_child_automation_id(label, "latest-reply") };

                            // 4. Sensitive container ("vault-card") with a real child control
                            //    that MUST NOT be descended into by WindowsUiaProbe!
                            let vault = unsafe {
                                CreateWindowExW(
                                    Default::default(),
                                    PCWSTR(static_cls.as_ptr()),
                                    PCWSTR(to_wide("Private Vault").as_ptr()),
                                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
                                    20,
                                    170,
                                    220,
                                    60,
                                    Some(hwnd),
                                    None,
                                    Some(hinst.into()),
                                    None,
                                )
                            }
                            .expect("CreateWindowExW vault container");
                            unsafe { attach_child_automation_id(vault, "vault-card") };

                            let secret_inner = unsafe {
                                CreateWindowExW(
                                    Default::default(),
                                    PCWSTR(static_cls.as_ptr()),
                                    PCWSTR(to_wide("CANARY_SECRET_INNER_CHILD").as_ptr()),
                                    WS_CHILD | WS_VISIBLE,
                                    8,
                                    8,
                                    180,
                                    24,
                                    Some(vault),
                                    None,
                                    Some(hinst.into()),
                                    None,
                                )
                            }
                            .expect("CreateWindowExW secret inner child");
                            unsafe {
                                attach_child_automation_id(secret_inner, "secret-inner-child")
                            };
                        }

                        let _ = unsafe {
                            ShowWindow(
                                hwnd,
                                if spec.minimized {
                                    SW_MINIMIZE
                                } else {
                                    SW_SHOWNOACTIVATE
                                },
                            )
                        };
                        if !spec.minimized {
                            let _ = unsafe {
                                SetWindowPos(
                                    hwnd,
                                    Some(HWND_TOPMOST),
                                    0,
                                    0,
                                    0,
                                    0,
                                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                                )
                            };
                        }
                        let _ = unsafe { UpdateWindow(hwnd) };
                        let _ = ready_tx.send((hwnd.0 as isize, pwd_raw, btn_raw));

                        let mut msg = MSG::default();
                        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                            let _ = unsafe { TranslateMessage(&msg) };
                            unsafe { DispatchMessageW(&msg) };
                        }
                        unsafe { CoUninitialize() };
                    })
                    .expect("spawn Win32 UI test thread");

                let (hwnd_raw, password_edit_raw, button_raw) = ready_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("Win32 UI thread did not become ready");
                // Give DWM/UIA a brief moment to settle initial layout.
                std::thread::sleep(Duration::from_millis(40));

                Self {
                    class_name,
                    hwnd_raw,
                    password_edit_raw,
                    button_raw,
                    getobject_delay_ms: delay,
                    getobject_count,
                    stop_animating,
                    ui_thread: Some(ui_thread),
                }
            }

            fn getobject_count(&self) -> usize {
                self.getobject_count.load(Ordering::SeqCst)
            }

            fn set_password_text(&self, text: &str) {
                assert_ne!(self.password_edit_raw, 0);
                let wide = to_wide(text);
                let hwnd = HWND(self.password_edit_raw as *mut c_void);
                let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(wide.as_ptr())) };
            }

            fn hwnd(&self) -> HWND {
                HWND(self.hwnd_raw as *mut c_void)
            }
        }

        impl Drop for TestWin32Harness {
            fn drop(&mut self) {
                self.stop_animating.store(true, Ordering::SeqCst);
                self.getobject_delay_ms.store(0, Ordering::SeqCst);
                let _ = unsafe { PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                if let Some(handle) = self.ui_thread.take() {
                    let _ = handle.join();
                }
            }
        }

        #[test]
        fn com_mta_guard_respects_s_ok_s_false_and_never_uninitializes_rpc_e_changed_mode() {
            let ok_guard = ComMtaGuard::from_hresult(S_OK).unwrap();
            assert!(ok_guard.will_uninitialize());
            std::mem::forget(ok_guard); // Synthetic HRESULT test, do not call CoUninitialize.

            let false_guard = ComMtaGuard::from_hresult(S_FALSE).unwrap();
            assert!(false_guard.will_uninitialize());
            std::mem::forget(false_guard);

            let err = ComMtaGuard::from_hresult(RPC_E_CHANGED_MODE)
                .err()
                .expect("RPC_E_CHANGED_MODE must fail");
            assert!(
                matches!(err, ProbeError::Backend(ref msg) if msg.contains("RPC_E_CHANGED_MODE"))
            );

            // Real COM verification on a dedicated STA thread: CoInitializeEx(COINIT_MULTITHREADED)
            // returns RPC_E_CHANGED_MODE and ComMtaGuard must reject it without calling CoUninitialize.
            let sta_check = std::thread::spawn(|| {
                let hr_sta = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                assert!(hr_sta.is_ok());
                let res = ComMtaGuard::enter_mta();
                assert!(res.is_err());
                // STA apartment must still be initialized (second STA init returns S_FALSE).
                let hr_sta2 = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                assert_eq!(hr_sta2, S_FALSE);
                unsafe {
                    CoUninitialize();
                    CoUninitialize();
                }
            });
            sta_check.join().unwrap();
        }

        #[test]
        fn real_window_mta_snapshot_surface_mapping_and_idle_zero_listeners() {
            let _lock = UIA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

            // Capture OS session baseline for UiaClientsAreListening() BEFORE any probe runs.
            // On headless/CI Windows sessions this is `false`; on interactive Windows 11 desktops
            // with OS services like TabTip/TextInputHost it may already be `true` session-wide.
            // In all environments, our on-demand probe MUST NEVER flip `false -> true` and MUST
            // leave zero live COM clients, zero MTA workers, and zero WM_GETOBJECT listeners.
            let baseline_uia_listening = unsafe { UiaClientsAreListening().as_bool() };

            let win1 = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:1".to_string(),
                x: 80,
                y: 80,
                w: 360,
                h: 320,
                popup: false,
                with_controls: true,
                initial_password: "init".to_string(),
                minimized: false,
            });
            let win2 = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:2".to_string(),
                x: 480,
                y: 80,
                w: 240,
                h: 180,
                popup: true,
                with_controls: false,
                initial_password: String::new(),
                minimized: false,
            });
            let win3_minimized = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:3".to_string(),
                x: 80,
                y: 440,
                w: 240,
                h: 180,
                popup: false,
                with_controls: false,
                initial_password: String::new(),
                minimized: true,
            });

            // Redline 3: First-frame rAF readiness gate blocks COM/UIA before frame 1.
            let probe = WindowsUiaProbe::new()
                .with_window_classes([
                    win1.class_name.as_str(),
                    win2.class_name.as_str(),
                    win3_minimized.class_name.as_str(),
                ])
                .with_first_frame_gate(true);
            assert_eq!(probe.platform_name(), "windows-mta-uia");
            assert!(probe.capabilities().background_mta_only);
            assert!(!probe.capabilities().runs_on_main_thread);
            assert!(probe.capabilities().read_only_tree);
            assert!(probe.capabilities().hit_test);

            let pre_frame_err = probe
                .request_snapshot(ProbeRequest::for_surface(1, 1, ProbeBudget::default()))
                .unwrap_err();
            assert_eq!(pre_frame_err, ProbeError::HostUnavailable);
            assert_eq!(probe.active_uia_client_count(), 0);
            assert_eq!(probe.active_worker_count(), 0);
            assert_eq!(win1.getobject_count(), 0);

            probe.mark_surface_first_frame_ready(1);
            probe.mark_surface_first_frame_ready(2);
            probe.mark_surface_first_frame_ready(3);

            // Surface 1 full tree snapshot from background MTA thread (no deadlock!).
            let snap1 = probe
                .request_snapshot(ProbeRequest::for_surface(1, 1, ProbeBudget::default()))
                .expect("surface 1 snapshot must succeed");
            assert_eq!(snap1.surface_id, 1);
            assert_eq!(snap1.epoch, 1);
            assert!(!snap1.partial);
            assert!(snap1.viewport.w > 200.0 && snap1.viewport.h > 200.0);
            assert!(snap1.viewport.scale_factor > 0.0);

            // Root node matches `"nsh-surface:1"`.
            assert_eq!(snap1.nodes[0].kind, ViewKindTag::Root);
            assert_eq!(
                snap1.nodes[0].raw_identifier.as_deref(),
                Some("nsh-surface:1")
            );

            // Real Win32 Button ("send-btn") mapped with logical Points bounds.
            let send_btn = snap1
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("send-btn"))
                .expect("send-btn must be captured from real Win32 window");
            assert_eq!(send_btn.kind, ViewKindTag::Button);
            assert!(!send_btn.is_secure_input);
            assert!(!send_btn.hidden);
            assert!(send_btn.frame[2] > 50.0 && send_btn.frame[3] > 15.0);

            // Real Win32 ES_PASSWORD Edit ("password-input") detected via UIA_IsPasswordPropertyId.
            let pwd = snap1
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("password-input"))
                .expect("password-input must be captured");
            assert_eq!(pwd.kind, ViewKindTag::Input);
            assert!(pwd.is_secure_input);

            // Real Win32 Static ("latest-reply") captured cleanly.
            let static_lbl = snap1
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("latest-reply"))
                .expect("latest-reply must be captured");
            assert_eq!(static_lbl.kind, ViewKindTag::Text);

            // Sensitive container ("vault-card") marks is_secure_input and NEVER descends into
            // its real child ("secret-inner-child").
            let vault = snap1
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("vault-card"))
                .expect("vault-card container must be present");
            assert!(vault.is_secure_input);
            assert!(
                snap1.nodes.iter().all(|n| n.raw_identifier.as_deref()
                    != Some("secret-inner-child")
                    && n.parent_native_id != Some(vault.native_local_id)),
                "children inside sensitive/secure subtree must be skipped at probe boundary"
            );

            // Multi-window mapping: surface 2 resolves to the popup window independently.
            let snap2 = probe
                .request_snapshot(ProbeRequest::for_surface(2, 1, ProbeBudget::default()))
                .expect("surface 2 popup snapshot must succeed");
            assert_eq!(snap2.surface_id, 2);
            assert_eq!(
                snap2.nodes[0].raw_identifier.as_deref(),
                Some("nsh-surface:2")
            );
            assert!(snap2.viewport.w < snap1.viewport.w);

            // Max-nodes budget truncation returns partial = true cleanly.
            let partial_snap = probe
                .request_snapshot(ProbeRequest::for_surface(
                    1,
                    1,
                    ProbeBudget {
                        timeout_ms: 250,
                        max_nodes: 2,
                        max_depth: 16,
                    },
                ))
                .expect("max_nodes=2 snapshot must succeed as partial");
            assert!(partial_snap.partial);
            assert_eq!(partial_snap.nodes.len(), 2);
            assert!(
                partial_snap
                    .partial_reason
                    .as_deref()
                    .is_some_and(|r| r.contains("max_nodes"))
            );

            // Minimized window (IsIconic == true) is rejected by the window validity gate!
            let err3 = probe
                .request_snapshot(ProbeRequest::for_surface(3, 1, ProbeBudget::default()))
                .unwrap_err();
            assert_eq!(
                err3,
                ProbeError::SurfaceNotFound("nsh-surface:3".to_string())
            );

            // Drop probe & verify zero retained COM clients, zero workers, zero idle WM_GETOBJECT
            // activity, and no change to session-wide UiaClientsAreListening() baseline.
            assert_eq!(probe.active_uia_client_count(), 0);
            assert_eq!(probe.active_worker_count(), 0);
            let getobj_after_probe = win1.getobject_count();
            assert!(
                getobj_after_probe > 0,
                "real WM_GETOBJECT must have served snapshot"
            );
            drop(probe);

            // Mutate real Win32 control while probe is gone: zero new probe listeners exist.
            win1.set_password_text("idle_check");
            std::thread::sleep(Duration::from_millis(40));
            assert_eq!(
                win1.getobject_count(),
                getobj_after_probe,
                "idle window must receive zero additional WM_GETOBJECT calls from dropped probe"
            );

            drop(win3_minimized);
            drop(win2);
            drop(win1);
            assert_eq!(
                WindowsUiaProbe::uia_clients_are_listening(),
                baseline_uia_listening,
                "probe must never activate persistent session-wide UIA listeners"
            );
        }

        #[test]
        fn real_es_password_zero_length_leak_4_vs_24_chars() {
            let _lock = UIA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let baseline_uia_listening = WindowsUiaProbe::uia_clients_are_listening();

            let win = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:11".to_string(),
                x: 100,
                y: 100,
                w: 360,
                h: 320,
                popup: false,
                with_controls: true,
                initial_password: "aB3!".to_string(), // 4 chars
                minimized: false,
            });
            let probe = WindowsUiaProbe::new().with_window_classes([win.class_name.as_str()]);
            let policy = PrivacyPolicy {
                allow_non_sensitive_input_len: true,
                ..PrivacyPolicy::default()
            };

            // Snapshot with 4-character password.
            let snap_4 = probe
                .request_snapshot(ProbeRequest::for_surface(11, 1, ProbeBudget::default()))
                .expect("4-char password snapshot");
            let redacted_4 = redact_probe_snapshot(&snap_4, &policy);
            let json_4 = serde_json::to_string(&redacted_4).unwrap();

            let pwd_4 = snap_4
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("password-input"))
                .expect("password-input in 4-char snapshot");
            assert!(pwd_4.is_secure_input);
            let pwd_center_x = pwd_4.frame[0] + pwd_4.frame[2] * 0.5;
            let pwd_center_y = pwd_4.frame[1] + pwd_4.frame[3] * 0.5;
            let hit_4 = probe
                .probe_hit(11, 1, pwd_center_x, pwd_center_y)
                .expect("probe_hit on 4-char password");

            // Update the SAME real Win32 ES_PASSWORD Edit to a 24-character secret.
            win.set_password_text("SuperSecretPassword_9021");
            std::thread::sleep(Duration::from_millis(20));

            let snap_24 = probe
                .request_snapshot(ProbeRequest::for_surface(11, 1, ProbeBudget::default()))
                .expect("24-char password snapshot");
            let redacted_24 = redact_probe_snapshot(&snap_24, &policy);
            let json_24 = serde_json::to_string(&redacted_24).unwrap();
            let hit_24 = probe
                .probe_hit(11, 1, pwd_center_x, pwd_center_y)
                .expect("probe_hit on 24-char password");

            // Strong differential zero-leak assertions:
            assert_eq!(
                snap_4.nodes, snap_24.nodes,
                "raw ProbeNode list must be identical for 4-char vs 24-char ES_PASSWORD"
            );
            assert_eq!(
                redacted_4, redacted_24,
                "redacted snapshot must be identical for 4-char vs 24-char ES_PASSWORD"
            );
            assert_eq!(
                json_4, json_24,
                "serialized JSON must be byte-identical for 4-char vs 24-char ES_PASSWORD"
            );
            assert_eq!(
                hit_4, hit_24,
                "ElementFromPoint ProbeHit must be identical for 4-char vs 24-char ES_PASSWORD"
            );
            assert!(!json_24.contains("SuperSecretPassword"));
            assert!(!json_24.contains("aB3!"));
            assert!(!json_24.contains("CANARY_SECRET_INNER_CHILD"));

            // Also verify 1-char and 32-char passwords produce byte-identical redacted output.
            for extra_pwd in ["x", "0123456789abcdef0123456789abcdef"] {
                win.set_password_text(extra_pwd);
                std::thread::sleep(Duration::from_millis(10));
                let snap_extra = probe
                    .request_snapshot(ProbeRequest::for_surface(11, 1, ProbeBudget::default()))
                    .expect("extra password snapshot");
                let json_extra =
                    serde_json::to_string(&redact_probe_snapshot(&snap_extra, &policy)).unwrap();
                assert_eq!(json_extra, json_4);
            }

            let redacted_pwd = redacted_24
                .iter()
                .find(|n| n.test_id_code.as_deref() == Some("password-input"))
                .expect("redacted password node");
            assert_eq!(redacted_pwd.privacy, PrivacyLevel::MaskSubtree);

            assert_eq!(probe.active_uia_client_count(), 0);
            assert_eq!(probe.active_worker_count(), 0);
            drop(probe);
            drop(win);
            assert_eq!(
                WindowsUiaProbe::uia_clients_are_listening(),
                baseline_uia_listening
            );
        }

        #[test]
        fn real_window_element_from_point_hits_button_and_detects_modal_popup_occlusion() {
            let _lock = UIA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let baseline_uia_listening = WindowsUiaProbe::uia_clients_are_listening();

            let main_win = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:21".to_string(),
                x: 120,
                y: 120,
                w: 360,
                h: 320,
                popup: false,
                with_controls: true,
                initial_password: "secret".to_string(),
                minimized: false,
            });

            let probe = WindowsUiaProbe::new().with_window_classes([main_win.class_name.as_str()]);
            let snap = probe
                .request_snapshot(ProbeRequest::for_surface(21, 1, ProbeBudget::default()))
                .expect("main window snapshot");
            let send_btn = snap
                .nodes
                .iter()
                .find(|n| n.raw_identifier.as_deref() == Some("send-btn"))
                .expect("send-btn node");
            let btn_cx = send_btn.frame[0] + send_btn.frame[2] * 0.5;
            let btn_cy = send_btn.frame[1] + send_btn.frame[3] * 0.5;

            // 1. Unoccluded ElementFromPoint hits `"send-btn"` on the main window.
            let hit = probe
                .probe_hit(21, 1, btn_cx, btn_cy)
                .expect("probe_hit call")
                .expect("expected hit on send-btn");
            assert_eq!(hit.raw_identifier.as_deref(), Some("send-btn"));
            assert!(
                hit.z_order < MODAL_OCCLUSION_Z_BASE,
                "unoccluded main-window hit must not have modal occlusion z_order"
            );

            // 2. Spawn a real top-most modal/popup window directly covering the entire main window.
            let modal_popup = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:22".to_string(),
                x: 100,
                y: 100,
                w: 420,
                h: 380,
                popup: true,
                with_controls: false,
                initial_password: String::new(),
                minimized: false,
            });
            // Ensure popup is positioned above main window in Z-order.
            let _ = unsafe {
                SetWindowPos(
                    modal_popup.hwnd(),
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            std::thread::sleep(Duration::from_millis(40));

            let occluded_hit = probe
                .probe_hit(21, 1, btn_cx, btn_cy)
                .expect("occluded probe_hit call")
                .expect("expected hit on occluding modal popup");
            assert_eq!(
                occluded_hit.raw_identifier.as_deref(),
                Some("nsh-surface:22"),
                "ElementFromPoint must identify the occluding top-level modal/popup"
            );
            assert!(
                occluded_hit.z_order >= MODAL_OCCLUSION_Z_BASE,
                "modal/popup occlusion must elevate z_order above main surface"
            );

            assert_eq!(probe.active_uia_client_count(), 0);
            assert_eq!(probe.active_worker_count(), 0);
            drop(modal_popup);
            drop(probe);
            drop(main_win);
            assert_eq!(
                WindowsUiaProbe::uia_clients_are_listening(),
                baseline_uia_listening
            );
        }

        #[test]
        fn timeout_budget_aborts_slow_wm_getobject_without_hanging() {
            let _lock = UIA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let baseline_uia_listening = WindowsUiaProbe::uia_clients_are_listening();

            let slow_win = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:31".to_string(),
                x: 140,
                y: 140,
                w: 300,
                h: 220,
                popup: false,
                with_controls: false,
                initial_password: String::new(),
                minimized: false,
            });
            // Simulate a stalled UI thread taking 350 ms per WM_GETOBJECT while budget is 60 ms.
            slow_win.getobject_delay_ms.store(350, Ordering::SeqCst);

            let probe = WindowsUiaProbe::new().with_window_classes([slow_win.class_name.as_str()]);
            let started = Instant::now();
            let err = probe
                .request_snapshot(ProbeRequest::for_surface(
                    31,
                    1,
                    ProbeBudget {
                        timeout_ms: 60,
                        max_nodes: 200,
                        max_depth: 16,
                    },
                ))
                .unwrap_err();
            let elapsed = started.elapsed();

            assert_eq!(err, ProbeError::Timeout(60));
            assert!(
                elapsed < Duration::from_millis(250),
                "timed-out snapshot must return promptly instead of hanging (took {elapsed:?})"
            );

            // Allow background worker to finish winding down after slow WM_GETOBJECT completes.
            slow_win.getobject_delay_ms.store(0, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(450));
            assert_eq!(probe.active_uia_client_count(), 0);
            assert_eq!(probe.active_worker_count(), 0);
            drop(probe);
            drop(slow_win);
            assert_eq!(
                WindowsUiaProbe::uia_clients_are_listening(),
                baseline_uia_listening
            );
        }

        #[test]
        fn probe_driver_and_rapid_sequential_snapshots_do_not_deadlock() {
            let _lock = UIA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let baseline_uia_listening = WindowsUiaProbe::uia_clients_are_listening();

            let win = TestWin32Harness::spawn(TestWindowSpec {
                surface_automation_id: "nsh-surface:41".to_string(),
                x: 160,
                y: 160,
                w: 340,
                h: 280,
                popup: false,
                with_controls: true,
                initial_password: "pw".to_string(),
                minimized: false,
            });
            let probe =
                Arc::new(WindowsUiaProbe::new().with_window_classes([win.class_name.as_str()]));
            let driver = ProbeDriver::new(probe, PrivacyPolicy::default());

            // 100 rapid sequential snapshots while UI thread handles real Win32 updates.
            for i in 0..100u32 {
                if i % 10 == 0 && win.button_raw != 0 {
                    let txt = to_wide(if i % 20 == 0 { "Send" } else { "OK" });
                    let _ = unsafe {
                        SetWindowTextW(HWND(win.button_raw as *mut c_void), PCWSTR(txt.as_ptr()))
                    };
                }
                let (_vp, nodes, partial, _) = driver
                    .capture_redacted_sync(
                        ProbeRequest::for_surface(41, 1, ProbeBudget::default()),
                        || 1,
                    )
                    .expect("rapid sequential snapshot must not deadlock");
                assert!(!partial);
                assert!(
                    nodes
                        .iter()
                        .any(|n| n.test_id_code.as_deref() == Some("send-btn"))
                );
                assert!(
                    nodes
                        .iter()
                        .any(|n| n.test_id_code.as_deref() == Some("password-input")
                            && n.privacy == PrivacyLevel::MaskSubtree)
                );
            }

            // Stale epoch rejection through ProbeDriver.
            let stale_err = driver
                .capture_redacted_sync(
                    ProbeRequest::for_surface(41, 1, ProbeBudget::default()),
                    || 2,
                )
                .unwrap_err();
            assert_eq!(
                stale_err,
                ProbeError::StaleEpoch {
                    expected: 2,
                    actual: 1
                }
            );

            drop(driver);
            drop(win);
            assert_eq!(
                WindowsUiaProbe::uia_clients_are_listening(),
                baseline_uia_listening
            );
        }
    }
}

#[cfg(test)]
mod cross_platform_tests {
    use nsh_replay_protocol::ViewKindTag;

    use super::{
        UIA_CONTROL_TYPE_BUTTON, UIA_CONTROL_TYPE_DOCUMENT, UIA_CONTROL_TYPE_EDIT,
        UIA_CONTROL_TYPE_LIST, UIA_CONTROL_TYPE_TEXT, UIA_CONTROL_TYPE_WINDOW,
        classify_uia_control_type, is_sensitive_automation_id, logical_point_to_physical_screen_px,
        parse_uia_surface_automation_id, physical_px_rect_to_logical_points,
    };

    #[test]
    fn mixed_dpi_round_trip_for_100_150_and_200_percent_monitors() {
        for &(scale, origin) in &[
            (1.0f32, [100.0f32, 50.0f32]),
            (1.5f32, [1920.0f32, 120.0f32]),
            (2.0f32, [-2560.0f32, 80.0f32]),
        ] {
            let logical_rect = [24.0f32, 60.0f32, 180.0f32, 44.0f32];
            let tl_px = logical_point_to_physical_screen_px(
                [logical_rect[0], logical_rect[1]],
                origin,
                scale,
            );
            let br_px = logical_point_to_physical_screen_px(
                [
                    logical_rect[0] + logical_rect[2],
                    logical_rect[1] + logical_rect[3],
                ],
                origin,
                scale,
            );
            let round_tripped = physical_px_rect_to_logical_points(
                [
                    tl_px[0] as f32,
                    tl_px[1] as f32,
                    br_px[0] as f32,
                    br_px[1] as f32,
                ],
                origin,
                scale,
            );
            for i in 0..4 {
                assert!(
                    (round_tripped[i] - logical_rect[i]).abs() <= 0.5,
                    "DPI scale {scale} axis {i} mismatch: got {}, expected {}",
                    round_tripped[i],
                    logical_rect[i]
                );
            }
        }
    }

    #[test]
    fn uia_control_type_and_sensitive_marker_classification() {
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_BUTTON, false),
            ViewKindTag::Button
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_EDIT, false),
            ViewKindTag::Input
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_TEXT, true),
            ViewKindTag::Input
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_TEXT, false),
            ViewKindTag::Text
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_LIST, false),
            ViewKindTag::Scroll
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_DOCUMENT, false),
            ViewKindTag::WebView
        );
        assert_eq!(
            classify_uia_control_type(UIA_CONTROL_TYPE_WINDOW, false),
            ViewKindTag::Root
        );

        assert!(is_sensitive_automation_id(Some("password-input")));
        assert!(is_sensitive_automation_id(Some("vault-card")));
        assert!(is_sensitive_automation_id(Some("nsh-replay:mask-subtree")));
        assert!(!is_sensitive_automation_id(Some("send-btn")));
        assert!(!is_sensitive_automation_id(None));

        assert_eq!(parse_uia_surface_automation_id("nsh-surface:1"), Some(1));
        assert_eq!(
            parse_uia_surface_automation_id(" nsh-surface:42 "),
            Some(42)
        );
        assert_eq!(parse_uia_surface_automation_id("nsh-surface:abc"), None);
    }
}
