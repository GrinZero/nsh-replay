//! macOS read-only AppKit `NSView` probe + cross-platform coordinate/identifier helpers.
//!
//! Design constraints:
//! - Matches app-owned visible `NSWindow` content roots by deterministic `accessibilityIdentifier`
//!   `"nsh-surface:<surface_id>"` (mounted by `SurfaceObserverRoot`).
//! - Converts AppKit bottom-left coordinates into top-left origin logical Points when `!isFlipped`.
//! - NEVER reads `stringValue`, `attributedStringValue`, or password length from `NSTextField` / `NSSecureTextField`.
//! - Skips `NSSecureTextField` and `MaskSubtree` interiors entirely.

use super::SurfaceId;
#[cfg(target_os = "macos")]
use super::{ProbeCapabilities, ProbeError, ProbeNode, ProbeRequest, SurfaceSnapshot};

/// Parses `"nsh-surface:<id>"` from an `NSView.accessibilityIdentifier`.
pub fn parse_macos_surface_root_id(identifier: &str) -> Option<SurfaceId> {
    identifier
        .trim()
        .strip_prefix("nsh-surface:")?
        .parse::<SurfaceId>()
        .ok()
}

/// Converts a rect `[x, y, w, h]` in an AppKit root view of height `root_height` into
/// top-left origin logical Points matching NSH `pageX/pageY`.
pub fn flip_macos_rect_to_top_left(
    rect: [f32; 4],
    root_height: f32,
    root_is_flipped: bool,
) -> [f32; 4] {
    if root_is_flipped {
        rect
    } else {
        [rect[0], root_height - (rect[1] + rect[3]), rect[2], rect[3]]
    }
}

/// Classifies an AppKit Objective-C class name into a `ViewKindTag` + `is_secure_input`.
pub fn classify_appkit_class(class_name: &str) -> (nsh_replay_protocol::ViewKindTag, bool) {
    use nsh_replay_protocol::ViewKindTag;
    if class_name.contains("SecureText") {
        (ViewKindTag::Input, true)
    } else if class_name.contains("ScrollView") || class_name.contains("ClipView") {
        (ViewKindTag::Scroll, false)
    } else if class_name.contains("TextField") || class_name.contains("TextView") {
        (ViewKindTag::Input, false)
    } else if class_name.contains("Button") {
        (ViewKindTag::Button, false)
    } else if class_name.contains("WKWebView") || class_name.contains("WebView") {
        (ViewKindTag::WebView, false)
    } else if class_name.contains("ImageView") {
        (ViewKindTag::Image, false)
    } else {
        (ViewKindTag::View, false)
    }
}

/// Read-only macOS AppKit `NSView` tree probe.
///
/// Safe in headless CLI/test environments: if `NSApplication.sharedApplication` has no visible
/// windows matching `"nsh-surface:<id>"`, returns `Err(ProbeError::SurfaceNotFound)` cleanly
/// without initializing UI state or mutating any window.
#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, Copy)]
pub struct AppKitProbe;

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, c_char, c_void};
    use std::time::Instant;

    use nsh_replay_protocol::{Insets, ViewportState};

    use super::{
        AppKitProbe, ProbeCapabilities, ProbeError, ProbeNode, ProbeRequest, SurfaceSnapshot,
        classify_appkit_class, flip_macos_rect_to_top_left,
    };
    use crate::probe::PlatformProbe;

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    struct NSPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    struct NSSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    struct NSRect {
        origin: NSPoint,
        size: NSSize,
    }

    #[allow(clippy::duplicated_attributes)]
    #[link(name = "objc")]
    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn object_getClassName(obj: *mut c_void) -> *const c_char;
        fn objc_msgSend();
    }

    unsafe fn sel(name: &CStr) -> *mut c_void {
        unsafe { sel_registerName(name.as_ptr()) }
    }

    unsafe fn msg_ptr(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) }
    }

    unsafe fn msg_usize(obj: *mut c_void, selector: *mut c_void) -> usize {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) }
    }

    unsafe fn msg_ptr_usize(obj: *mut c_void, selector: *mut c_void, idx: usize) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector, idx) }
    }

    unsafe fn msg_bool(obj: *mut c_void, selector: *mut c_void) -> bool {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i8 =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) != 0 }
    }

    unsafe fn msg_f64(obj: *mut c_void, selector: *mut c_void) -> f64 {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) }
    }

    unsafe fn msg_rect(obj: *mut c_void, selector: *mut c_void) -> NSRect {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> NSRect =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) }
    }

    unsafe fn msg_convert_rect(
        view: *mut c_void,
        selector: *mut c_void,
        rect: NSRect,
        to_view: *mut c_void,
    ) -> NSRect {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, NSRect, *mut c_void) -> NSRect =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(view, selector, rect, to_view) }
    }

    unsafe fn read_nsstring(nsstr: *mut c_void) -> Option<String> {
        if nsstr.is_null() {
            return None;
        }
        let s_utf8 = unsafe { sel(c"UTF8String") };
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        let ptr = unsafe { f(nsstr, s_utf8) };
        if ptr.is_null() {
            return None;
        }
        let cstr = unsafe { CStr::from_ptr(ptr) };
        Some(cstr.to_string_lossy().into_owned())
    }

    unsafe fn view_identifier(view: *mut c_void) -> Option<String> {
        let s_ax = unsafe { sel(c"accessibilityIdentifier") };
        let s_resp = unsafe { sel(c"respondsToSelector:") };
        let f_resp: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        if unsafe { f_resp(view, s_resp, s_ax) == 0 } {
            return None;
        }
        let nsstr = unsafe { msg_ptr(view, s_ax) };
        unsafe { read_nsstring(nsstr) }.filter(|s| !s.is_empty())
    }

    unsafe fn find_surface_root(
        view: *mut c_void,
        marker: &str,
        depth: usize,
        max_depth: usize,
    ) -> Option<*mut c_void> {
        if view.is_null() || depth > max_depth {
            return None;
        }
        if let Some(id) = unsafe { view_identifier(view) }
            && id == marker
        {
            return Some(view);
        }
        let subviews = unsafe { msg_ptr(view, sel(c"subviews")) };
        if subviews.is_null() {
            return None;
        }
        let count = unsafe { msg_usize(subviews, sel(c"count")) };
        let s_obj_at = unsafe { sel(c"objectAtIndex:") };
        for i in 0..count {
            let child = unsafe { msg_ptr_usize(subviews, s_obj_at, i) };
            if let Some(found) = unsafe { find_surface_root(child, marker, depth + 1, max_depth) } {
                return Some(found);
            }
        }
        None
    }

    impl PlatformProbe for AppKitProbe {
        fn platform_name(&self) -> &'static str {
            "macos-appkit"
        }

        fn capabilities(&self) -> ProbeCapabilities {
            ProbeCapabilities {
                read_only_tree: true,
                hit_test: false,
                insets: true,
                scroll_state: false,
                runs_on_main_thread: true,
                background_mta_only: false,
            }
        }

        fn request_snapshot(&self, req: ProbeRequest) -> Result<SurfaceSnapshot, ProbeError> {
            let started = Instant::now();
            // Safety: Only inspect already-initialized NSApplication owned by this process.
            let nsapp_cls = unsafe { objc_getClass(c"NSApplication".as_ptr()) };
            if nsapp_cls.is_null() {
                return Err(ProbeError::HostUnavailable);
            }
            // Use `NSApp` via `sharedApplication` only if main thread; otherwise fail gracefully.
            let ns_thread_cls = unsafe { objc_getClass(c"NSThread".as_ptr()) };
            if ns_thread_cls.is_null() || !unsafe { msg_bool(ns_thread_cls, sel(c"isMainThread")) }
            {
                return Err(ProbeError::Backend(
                    "AppKitProbe must be invoked on the main thread".to_string(),
                ));
            }
            let app = unsafe { msg_ptr(nsapp_cls, sel(c"sharedApplication")) };
            if app.is_null() {
                return Err(ProbeError::HostUnavailable);
            }
            let windows = unsafe { msg_ptr(app, sel(c"windows")) };
            if windows.is_null() {
                return Err(ProbeError::SurfaceNotFound(req.root_marker));
            }

            let win_count = unsafe { msg_usize(windows, sel(c"count")) };
            let s_obj_at = unsafe { sel(c"objectAtIndex:") };
            let s_visible = unsafe { sel(c"isVisible") };
            let s_content = unsafe { sel(c"contentView") };
            let s_backing_scale = unsafe { sel(c"backingScaleFactor") };

            let mut matched_root: Option<(*mut c_void, f32)> = None;
            for i in 0..win_count {
                let win = unsafe { msg_ptr_usize(windows, s_obj_at, i) };
                if win.is_null() || !unsafe { msg_bool(win, s_visible) } {
                    continue;
                }
                let content = unsafe { msg_ptr(win, s_content) };
                if let Some(root) =
                    unsafe { find_surface_root(content, &req.root_marker, 0, req.budget.max_depth) }
                {
                    let scale = unsafe { msg_f64(win, s_backing_scale) } as f32;
                    matched_root = Some((root, if scale > 0.0 { scale } else { 1.0 }));
                    break;
                }
            }

            let Some((root_view, scale_factor)) = matched_root else {
                return Err(ProbeError::SurfaceNotFound(req.root_marker));
            };

            let s_bounds = unsafe { sel(c"bounds") };
            let s_is_flipped = unsafe { sel(c"isFlipped") };
            let s_is_hidden = unsafe { sel(c"isHidden") };
            let s_alpha = unsafe { sel(c"alphaValue") };
            let s_layer = unsafe { sel(c"layer") };
            let s_masks = unsafe { sel(c"masksToBounds") };
            let s_subviews = unsafe { sel(c"subviews") };
            let s_convert = unsafe { sel(c"convertRect:toView:") };

            let root_bounds = unsafe { msg_rect(root_view, s_bounds) };
            let root_is_flipped = unsafe { msg_bool(root_view, s_is_flipped) };
            let root_w = root_bounds.size.width as f32;
            let root_h = root_bounds.size.height as f32;

            let mut nodes: Vec<ProbeNode> = Vec::new();
            let mut partial = false;
            let mut partial_reason: Option<String> = None;
            let mut stack: Vec<(*mut c_void, Option<u32>, usize)> = vec![(root_view, None, 0)];
            let mut next_local_id = 1u32;

            while let Some((view, parent_id, depth)) = stack.pop() {
                if nodes.len() >= req.budget.max_nodes {
                    partial = true;
                    partial_reason = Some(format!(
                        "max_nodes budget ({}) reached",
                        req.budget.max_nodes
                    ));
                    break;
                }
                if started.elapsed().as_millis() as u64 > req.budget.timeout_ms {
                    partial = true;
                    partial_reason = Some(format!(
                        "timeout budget ({} ms) reached",
                        req.budget.timeout_ms
                    ));
                    break;
                }

                let local_id = next_local_id;
                next_local_id += 1;
                let cls_name = unsafe {
                    let ptr = object_getClassName(view);
                    if ptr.is_null() {
                        ""
                    } else {
                        CStr::from_ptr(ptr).to_str().unwrap_or("")
                    }
                };
                let (kind, is_secure_input) = classify_appkit_class(cls_name);
                let raw_identifier = unsafe { view_identifier(view) };
                let bounds = unsafe { msg_rect(view, s_bounds) };
                let converted = unsafe { msg_convert_rect(view, s_convert, bounds, root_view) };
                let frame = flip_macos_rect_to_top_left(
                    [
                        converted.origin.x as f32,
                        converted.origin.y as f32,
                        converted.size.width as f32,
                        converted.size.height as f32,
                    ],
                    root_h,
                    root_is_flipped,
                );
                let hidden = unsafe { msg_bool(view, s_is_hidden) };
                let alpha = unsafe { msg_f64(view, s_alpha) } as f32;
                let layer = unsafe { msg_ptr(view, s_layer) };
                let clips_to_bounds = if layer.is_null() {
                    false
                } else {
                    unsafe { msg_bool(layer, s_masks) }
                };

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
                    alpha,
                    clips_to_bounds,
                    z_order,
                });

                // Never descend into secure inputs!
                if is_secure_input || depth >= req.budget.max_depth {
                    continue;
                }

                let subviews = unsafe { msg_ptr(view, s_subviews) };
                if !subviews.is_null() {
                    let count = unsafe { msg_usize(subviews, sel(c"count")) };
                    for i in (0..count).rev() {
                        let child = unsafe { msg_ptr_usize(subviews, s_obj_at, i) };
                        if !child.is_null() {
                            stack.push((child, Some(local_id), depth + 1));
                        }
                    }
                }
            }

            Ok(SurfaceSnapshot {
                surface_id: req.surface_id,
                epoch: req.epoch,
                viewport: ViewportState {
                    w: root_w,
                    h: root_h,
                    insets: Insets::default(),
                    scale_factor,
                },
                nodes,
                partial,
                partial_reason,
                elapsed_us: started.elapsed().as_micros() as u64,
            })
        }
    }
}
