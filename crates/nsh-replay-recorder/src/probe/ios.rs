//! iOS Simulator & Device UIKit read-only probe contract + geometry alignment helpers.
//!
//! Verified against `nsh-platform-ios` (`mount.rs`, `native_view.rs`, `touch.rs`, `input.rs`, `surface.rs`):
//! - Coordinate alignment (immune to iOS keyboard pan shifts on `R.bounds.origin`):
//!   `rect_in_root = V.convertRect(V.bounds, toView: R) - R.bounds.origin`
//! - `Input` containers hold geometry while inner `UITextField`/`UITextView` holds
//!   `accessibilityIdentifier` and `isSecureTextEntry`: merge into a single node and force
//!   `MaskSubtree` + zero length read when `isSecureTextEntry == true`.
//! - Effective bottom occlusion is ALWAYS `max(safe_area_bottom, keyboard_overlap)` — NEVER sum!

use nsh_replay_protocol::{Insets, ViewKindTag};

use super::ProbeNode;
#[cfg(target_os = "ios")]
use super::{ProbeCapabilities, ProbeError, ProbeRequest, SurfaceSnapshot};

/// Aligns a UIKit rect converted via `V.convertRect(V.bounds, toView: R)` by subtracting
/// `R.bounds.origin`, producing top-left logical Points matching `TouchTracker` `pageX/pageY`
/// even when the iOS keyboard pans `R.bounds.origin`.
pub fn align_uikit_rect_to_surface_root(
    converted_rect: [f32; 4],
    root_bounds_origin: [f32; 2],
) -> [f32; 4] {
    [
        converted_rect[0] - root_bounds_origin[0],
        converted_rect[1] - root_bounds_origin[1],
        converted_rect[2],
        converted_rect[3],
    ]
}

/// Computes effective bottom occlusion for iOS (safe area bottom vs keyboard height).
/// Never double-subtracts!
pub fn uikit_effective_bottom_inset(safe_area_bottom: f32, keyboard_overlap: f32) -> f32 {
    Insets {
        safe_area: [0.0, 0.0, safe_area_bottom, 0.0],
        keyboard: [0.0, 0.0, keyboard_overlap, 0.0],
    }
    .effective_bottom()
}

/// Merges an NSH iOS `Input` outer container node with its inner `UITextField`/`UITextView`
/// editor metadata so `accessibilityIdentifier` and `isSecureTextEntry` are preserved on a single
/// node and secure interiors are never traversed.
pub fn merge_uikit_input_container_and_editor(
    container: ProbeNode,
    editor_identifier: Option<String>,
    editor_is_secure_text_entry: bool,
) -> ProbeNode {
    ProbeNode {
        kind: ViewKindTag::Input,
        raw_identifier: editor_identifier.or(container.raw_identifier),
        is_secure_input: container.is_secure_input || editor_is_secure_text_entry,
        ..container
    }
}

/// Computes streaming reply scroll gap and occlusion diagnosis for mobile chat lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollOcclusionDiagnosis {
    /// Positive when scroll list has not scrolled all the way to the bottom (`max_y - offset_y`).
    pub scroll_gap_pt: f32,
    /// True when the anchor bottom extends past the effective visible bottom (`viewport_h - effective_bottom`).
    pub occluded_by_bottom_inset: bool,
    pub effective_bottom_inset: f32,
}

pub fn diagnose_uikit_scroll_occlusion(
    viewport_h: f32,
    insets: Insets,
    scroll_offset_y: f32,
    scroll_viewport_h: f32,
    scroll_content_h: f32,
    anchor_bottom_in_viewport: f32,
) -> ScrollOcclusionDiagnosis {
    let max_offset_y = (scroll_content_h - scroll_viewport_h).max(0.0);
    let scroll_gap_pt = (max_offset_y - scroll_offset_y).max(0.0);
    let effective_bottom_inset = insets.effective_bottom();
    let visible_bottom = viewport_h - effective_bottom_inset;
    let occluded_by_bottom_inset = anchor_bottom_in_viewport > visible_bottom + 0.5;
    ScrollOcclusionDiagnosis {
        scroll_gap_pt,
        occluded_by_bottom_inset,
        effective_bottom_inset,
    }
}

/// iOS UIKit on-demand read-only probe skeleton (`cfg(target_os = "ios")`).
///
/// Covers both `aarch64-apple-ios-sim` (iOS Simulator) and `aarch64-apple-ios` (device) via
/// Objective-C / `objc2-ui-kit` without Swift glue.
#[cfg(target_os = "ios")]
#[derive(Debug, Default, Clone, Copy)]
pub struct UiKitProbe;

#[cfg(target_os = "ios")]
impl super::PlatformProbe for UiKitProbe {
    fn platform_name(&self) -> &'static str {
        "ios-uikit"
    }

    fn capabilities(&self) -> ProbeCapabilities {
        ProbeCapabilities {
            read_only_tree: true,
            hit_test: false,
            insets: true,
            scroll_state: true,
            runs_on_main_thread: true,
            background_mta_only: false,
        }
    }

    fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
        // Wire to UIWindowScene.windows main-thread read-only traversal when embedded in iOS host.
        Err(ProbeError::SurfaceNotFound(req.root_marker))
    }
}
