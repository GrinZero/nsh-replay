//! Windows on-demand background-MTA `IUIAutomation` probe slot + cross-platform DPI/UIA helpers.
//!
//! # Mandatory Windows UIA Redlines (see `docs/WINDOWS_ADAPTER_CONTRACT.md`)
//! 1. **NEVER call `IUIAutomation` on the UI main thread** (guaranteed deadlock against WM_GETOBJECT).
//!    Always run inside a dedicated `COINIT_MULTITHREADED` (MTA) worker thread with 200..500 ms budget.
//! 2. **NEVER keep persistent UIA event listeners or long-lived `IUIAutomation` instances**:
//!    create `IUIAutomation` on demand, capture a single snapshot, and `Drop` immediately so
//!    `UiaClientsAreListening()` stays `false` when idle.
//! 3. **Mixed-DPI normalization**: convert physical screen pixels (`BoundingRectangle`) relative
//!    to the window client origin and divide by per-monitor `scale_factor` (`GetDpiForWindow / 96.0`)
//!    to emit top-left origin logical Points matching NSH TSX `pageX/pageY`.
//! 4. **First-frame rAF & window validity guard**: verify `IsWindow`, `IsWindowVisible`, and
//!    `!IsIconic` before starting traversal; match `"nsh-surface:<surface_id>"` via UIA `AutomationId`.
//! 5. **Zero password length read**: if `UIA_IsPasswordPropertyId == true`, NEVER query
//!    `ValuePattern.CurrentValue` or length; emit `is_secure_input = true` and skip subtree!

use super::SurfaceId;
#[cfg(all(target_os = "windows", feature = "windows-uia"))]
use super::{ProbeCapabilities, ProbeError, ProbeRequest, SurfaceSnapshot};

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

/// Windows MTA on-demand `IUIAutomation` probe slot (`#[cfg(target_os = "windows")]` +
/// `feature = "windows-uia"`).
///
/// See `docs/WINDOWS_ADAPTER_CONTRACT.md` for the full implementation checklist for the Windows worker.
#[cfg(all(target_os = "windows", feature = "windows-uia"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsUiaProbe;

#[cfg(all(target_os = "windows", feature = "windows-uia"))]
impl super::PlatformProbe for WindowsUiaProbe {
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

    fn request_snapshot(&self, _req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
        // Slot reserved for Windows MTA `CoInitializeEx(COINIT_MULTITHREADED)` +
        // on-demand `IUIAutomation` snapshot + immediate `Drop`.
        Err(ProbeError::Unsupported)
    }
}
