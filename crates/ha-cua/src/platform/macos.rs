//! Native macOS backend using Apple C frameworks + minimal ObjC ARC shim.

use super::{AxQueryOptions, CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
use crate::types::{
    AppInfo, AxNode, AxTreeResult, CuaConfig, CuaError, CuaErrorCode, InstalledAppInfo,
    MouseButton, ObservationQuality, ObservationQualityStatus, OcrResult, PermissionFlags,
    ProcessIdentity, ScreenshotPayload, WindowBounds, WindowInfo,
};
use base64::Engine;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type CFDataRef = *const c_void;
type AXUIElementRef = *const c_void;
type CGEventSourceRef = *const c_void;
type CGEventRef = *const c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

const K_AX_VALUE_CGPOINT: u32 = 1;
const K_AX_VALUE_CGSIZE: u32 = 2;
const K_AX_VALUE_CFRANGE: u32 = 4;

const K_CG_WINDOW_LIST_ALL: u32 = 0;
const K_CG_WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1;
const K_CG_NULL_WINDOW_ID: u32 = 0;

const K_CG_EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SCROLL_UNIT_LINE: u32 = 1;

const K_CG_EVENT_LEFT_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_UP: u32 = 2;
const K_CG_EVENT_RIGHT_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_DRAGGED: u32 = 7;
const K_CG_EVENT_OTHER_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_UP: u32 = 26;
const K_CG_EVENT_OTHER_DRAGGED: u32 = 27;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;

const K_CF_PROPERTY_LIST_IMMUTABLE: usize = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CFRange {
    location: isize,
    length: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;

    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(alloc: CFTypeRef, c_str: *const c_char, enc: u32) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, enc: u32) -> isize;
    fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, buf_size: isize, enc: u32) -> bool;

    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(arr: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: isize) -> CFTypeRef;

    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;

    fn CFNumberGetTypeID() -> usize;
    fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value_ptr: *const c_void) -> CFNumberRef;
    fn CFNumberGetValue(num: CFNumberRef, kind: isize, value_ptr: *mut c_void) -> bool;

    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(b: CFBooleanRef) -> bool;
    static kCFBooleanTrue: CFBooleanRef;
    static kCFBooleanFalse: CFBooleanRef;

    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFDataRef;
    fn CFPropertyListCreateWithData(
        alloc: CFTypeRef,
        data: CFDataRef,
        options: usize,
        format: *mut usize,
        err: *mut CFTypeRef,
    ) -> CFTypeRef;

    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, timeout_secs: f32) -> i32;
    fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attr: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementIsAttributeSettable(el: AXUIElementRef, attr: CFStringRef, out_settable: *mut u8) -> i32;
    fn AXUIElementSetAttributeValue(el: AXUIElementRef, attr: CFStringRef, val: CFTypeRef) -> i32;
    fn AXUIElementCopyActionNames(el: AXUIElementRef, out: *mut CFArrayRef) -> i32;
    fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> i32;
    fn _AXUIElementGetWindow(el: AXUIElementRef, out_window_id: *mut u32) -> i32;
    fn AXValueGetValue(val: CFTypeRef, val_type: u32, out_ptr: *mut c_void) -> bool;
    fn AXValueCreate(val_type: u32, val_ptr: *const c_void) -> CFTypeRef;

    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;

    fn CGEventSourceCreate(state_id: i32) -> CGEventSourceRef;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        cursor_pos: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(event: CGEventRef, len: usize, chars: *const u16);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventPostToPid(pid: i32, event: CGEventRef);

    fn ha_cua_free_buf(ptr: *mut c_void);
    fn ha_cua_proc_identity(
        pid: i32,
        out_sec: *mut u64,
        out_usec: *mut u64,
        path_buf: *mut c_char,
        path_cap: usize,
        out_errno: *mut i32,
    ) -> i32;
    fn ha_cua_frontmost_pid() -> i32;
    fn ha_cua_list_running_apps(out_json: *mut *mut c_char, out_len: *mut usize) -> i32;
    fn ha_cua_activate_app(pid: i32, err_buf: *mut c_char, err_cap: usize) -> i32;
    fn ha_cua_unhide_app(pid: i32, err_buf: *mut c_char, err_cap: usize) -> i32;
    fn ha_cua_launch_app(
        app_path: *const c_char,
        activate: i32,
        timeout_ms: i32,
        out_pid: *mut i32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn ha_cua_capture_window_png(
        window_id: u32,
        pid: i32,
        exp_x: f64,
        exp_y: f64,
        exp_w: f64,
        exp_h: f64,
        long_edge: u32,
        max_bytes: u32,
        timeout_ms: u32,
        out_png: *mut *mut u8,
        out_len: *mut usize,
        out_w: *mut u32,
        out_h: *mut u32,
        err_code: *mut c_char,
        code_cap: usize,
        err_msg: *mut c_char,
        msg_cap: usize,
    ) -> i32;
    fn ha_cua_pasteboard_read_text(
        max_bytes: u32,
        out_text: *mut *mut c_char,
        out_len: *mut usize,
        out_change_count: *mut i64,
        out_has_text: *mut i32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn ha_cua_pasteboard_write_text(
        utf8: *const c_char,
        len: usize,
        out_change_count: *mut i64,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn ha_cua_pasteboard_clear();
    fn ha_cua_ocr_png(
        png_bytes: *const u8,
        png_len: usize,
        win_x: f64,
        win_y: f64,
        win_w: f64,
        win_h: f64,
        out_json: *mut *mut c_char,
        out_len: *mut usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
}

struct CfOwned(CFTypeRef);

unsafe impl Send for CfOwned {}

impl CfOwned {
    fn from_owned(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn retained(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            let r = unsafe { CFRetain(ptr) };
            Some(Self(r))
        }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

fn cf_string(s: &str) -> Result<CfOwned, CuaError> {
    let cs = CString::new(s).map_err(|_| CuaError::invalid("String contains interior NUL byte"))?;
    let ptr = unsafe { CFStringCreateWithCString(ptr::null(), cs.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    CfOwned::from_owned(ptr).ok_or_else(|| CuaError::new(CuaErrorCode::InternalError, "CFString allocation failed"))
}

fn cf_to_string(val: CFTypeRef) -> Option<String> {
    if val.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(val);
        let cap = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if cap <= 0 {
            return None;
        }
        let mut buf = vec![0u8; cap as usize];
        if CFStringGetCString(val, buf.as_mut_ptr() as *mut c_char, cap, K_CF_STRING_ENCODING_UTF8) {
            let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
            return Some(cstr.to_string_lossy().into_owned());
        }
        None
    }
}

fn cf_to_bool(val: CFTypeRef) -> Option<bool> {
    if val.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(val) == CFBooleanGetTypeID() {
            return Some(CFBooleanGetValue(val));
        }
        None
    }
}

fn cf_to_i64(val: CFTypeRef) -> Option<i64> {
    if val.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        if CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, (&mut out as *mut i64).cast()) {
            Some(out)
        } else {
            None
        }
    }
}

fn cf_to_f64(val: CFTypeRef) -> Option<f64> {
    if val.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: f64 = 0.0;
        if CFNumberGetValue(val, K_CF_NUMBER_FLOAT64_TYPE, (&mut out as *mut f64).cast()) {
            Some(out)
        } else {
            None
        }
    }
}

fn cf_dict_get(dict: CFDictionaryRef, key: &str) -> CFTypeRef {
    let Ok(k) = cf_string(key) else {
        return ptr::null();
    };
    unsafe { CFDictionaryGetValue(dict, k.as_ptr()) }
}

fn ax_copy_attr(el: AXUIElementRef, attr: &str) -> Result<Option<CfOwned>, CuaError> {
    let k = cf_string(attr)?;
    let mut out: CFTypeRef = ptr::null();
    let code = unsafe { AXUIElementCopyAttributeValue(el, k.as_ptr(), &mut out) };
    if code == 0 {
        Ok(CfOwned::from_owned(out))
    } else if code == -25212 || code == -25205 || code == -25200 {
        // attribute unsupported / no value / generic missing
        Ok(None)
    } else {
        Err(CuaError::new(
            CuaErrorCode::ElementUnavailable,
            format!("AX attribute `{attr}` failed with AXError {code}"),
        ))
    }
}

enum AxBoundsProbe {
    Valid(WindowBounds),
    ZeroArea,
    Missing,
}

fn ax_element_bounds_probe(el: AXUIElementRef) -> AxBoundsProbe {
    let Some(pos_val) = ax_copy_attr(el, "AXPosition").ok().flatten() else {
        return AxBoundsProbe::Missing;
    };
    let Some(size_val) = ax_copy_attr(el, "AXSize").ok().flatten() else {
        return AxBoundsProbe::Missing;
    };
    let mut pt = CGPoint { x: 0.0, y: 0.0 };
    let mut sz = CGSize {
        width: 0.0,
        height: 0.0,
    };
    let ok_p = unsafe { AXValueGetValue(pos_val.as_ptr(), K_AX_VALUE_CGPOINT, (&mut pt as *mut CGPoint).cast()) };
    let ok_s = unsafe { AXValueGetValue(size_val.as_ptr(), K_AX_VALUE_CGSIZE, (&mut sz as *mut CGSize).cast()) };
    if !ok_p || !ok_s {
        return AxBoundsProbe::Missing;
    }
    if sz.width.is_finite() && sz.height.is_finite() && (sz.width <= 0.0 || sz.height <= 0.0) {
        return AxBoundsProbe::ZeroArea;
    }
    let bounds = WindowBounds {
        x: pt.x,
        y: pt.y,
        width: sz.width,
        height: sz.height,
    };
    if bounds.is_valid() {
        AxBoundsProbe::Valid(bounds)
    } else {
        AxBoundsProbe::Missing
    }
}

fn ax_element_bounds_raw(el: AXUIElementRef) -> Option<WindowBounds> {
    match ax_element_bounds_probe(el) {
        AxBoundsProbe::Valid(bounds) => Some(bounds),
        AxBoundsProbe::ZeroArea | AxBoundsProbe::Missing => None,
    }
}

fn ax_is_attr_settable(el: AXUIElementRef, attr: &str) -> Option<bool> {
    let k = cf_string(attr).ok()?;
    let mut settable: u8 = 0;
    let code = unsafe { AXUIElementIsAttributeSettable(el, k.as_ptr(), &mut settable) };
    if code == 0 {
        Some(settable != 0)
    } else {
        None
    }
}

fn bounds_intersect(a: &WindowBounds, b: &WindowBounds) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

fn copy_ax_children(el: AXUIElementRef) -> Result<Option<CfOwned>, CuaError> {
    if let Ok(Some(visible)) = ax_copy_attr(el, "AXVisibleChildren") {
        let non_empty = unsafe {
            CFGetTypeID(visible.as_ptr()) == CFArrayGetTypeID()
                && CFArrayGetCount(visible.as_ptr()) > 0
        };
        if non_empty {
            return Ok(Some(visible));
        }
    }
    ax_copy_attr(el, "AXChildren")
}

fn is_interactive_ax_node(node: &AxNode) -> bool {
    let interactive_role = matches!(
        node.role.as_str(),
        "AXButton"
            | "AXTextField"
            | "AXTextArea"
            | "AXSecureTextField"
            | "AXSearchField"
            | "AXComboBox"
            | "AXPopUpButton"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXSwitch"
            | "AXSlider"
            | "AXLink"
            | "AXMenuItem"
            | "AXMenuButton"
            | "AXTab"
            | "AXRow"
            | "AXCell"
            | "AXOutlineRow"
            | "AXDisclosureTriangle"
            | "AXIncrementor"
            | "AXColorWell"
            | "AXDateField"
            | "AXStepper"
            | "AXSegmentedControl"
    );
    if interactive_role || node.editable == Some(true) {
        return true;
    }
    node.actions.iter().any(|a| {
        matches!(
            a.as_str(),
            "AXPress" | "AXConfirm" | "AXOpen" | "AXPick" | "AXIncrement" | "AXDecrement"
        )
    })
}

fn compute_observation_quality(
    nodes: &[AxNode],
    window_bounds: Option<WindowBounds>,
    details: bool,
    truncated: bool,
    has_unreadable: bool,
    frontmost_matches: bool,
) -> ObservationQuality {
    let interactive_nodes: Vec<&AxNode> = nodes.iter().filter(|n| is_interactive_ax_node(n)).collect();
    let interactive_count = interactive_nodes.len();
    let missing_bounds_count = interactive_nodes.iter().filter(|n| n.bounds.is_none()).count();
    let missing_bounds_ratio = if details && interactive_count > 0 {
        (missing_bounds_count as f64) / (interactive_count as f64)
    } else {
        0.0
    };
    let window_area = window_bounds
        .filter(WindowBounds::is_valid)
        .map(|b| b.width * b.height);
    let is_blind_spot = window_area.is_some_and(|area| area >= 40_000.0) && interactive_count <= 2;
    let is_partial_bounds = details && interactive_count > 0 && missing_bounds_ratio > 0.35;

    let mut reasons = Vec::new();
    if is_blind_spot {
        reasons.push("window_area>=40000 and interactive_count<=2".to_string());
    }
    if is_partial_bounds {
        reasons.push(format!("missing_bounds_ratio={missing_bounds_ratio:.3}>0.35"));
    }
    if truncated {
        reasons.push("ax_tree_truncated".to_string());
    }
    if !frontmost_matches {
        reasons.push("window_unfocused".to_string());
    }
    if has_unreadable {
        reasons.push("has_unreadable_elements".to_string());
    }

    let status = if is_blind_spot {
        ObservationQualityStatus::AxBlindSpot
    } else if is_partial_bounds {
        ObservationQualityStatus::PartialBounds
    } else if truncated {
        ObservationQualityStatus::AxTruncated
    } else if !frontmost_matches {
        ObservationQualityStatus::WindowUnfocused
    } else {
        ObservationQualityStatus::Complete
    };

    ObservationQuality {
        status,
        interactive_count,
        missing_bounds_ratio,
        truncated,
        has_unreadable,
        frontmost_matches,
        needs_auxiliary_perception: is_blind_spot || is_partial_bounds,
        reasons,
    }
}

fn ax_actions_raw(el: AXUIElementRef) -> Vec<String> {
    let mut arr: CFArrayRef = ptr::null();
    let code = unsafe { AXUIElementCopyActionNames(el, &mut arr) };
    if code != 0 || arr.is_null() {
        return Vec::new();
    }
    let Some(owned) = CfOwned::from_owned(arr) else {
        return Vec::new();
    };
    let count = unsafe { CFArrayGetCount(owned.as_ptr()) };
    let mut out = Vec::new();
    for i in 0..count {
        let item = unsafe { CFArrayGetValueAtIndex(owned.as_ptr(), i) };
        if let Some(name) = cf_to_string(item) {
            out.push(name);
        }
    }
    out
}

fn ax_value_preview(val: CFTypeRef) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(s) = cf_to_string(val) {
        return Some(s);
    }
    if let Some(b) = cf_to_bool(val) {
        return Some(b.to_string());
    }
    if let Some(n) = cf_to_f64(val) {
        return Some(n.to_string());
    }
    None
}

fn ax_window_id_of(el: AXUIElementRef) -> Option<u32> {
    let mut wid: u32 = 0;
    let code = unsafe { _AXUIElementGetWindow(el, &mut wid) };
    if code == 0 && wid > 0 {
        Some(wid)
    } else {
        None
    }
}

fn read_c_err(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

fn post_event(pid: i32, ev: CGEventRef, use_system_input: bool) {
    unsafe {
        if use_system_input {
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
        } else {
            CGEventPostToPid(pid, ev);
        }
    }
}

fn mouse_codes(button: MouseButton) -> (u32, u32, u32, u32) {
    match button {
        MouseButton::Left => (
            K_CG_EVENT_LEFT_DOWN,
            K_CG_EVENT_LEFT_UP,
            K_CG_EVENT_LEFT_DRAGGED,
            K_CG_MOUSE_BUTTON_LEFT,
        ),
        MouseButton::Right => (
            K_CG_EVENT_RIGHT_DOWN,
            K_CG_EVENT_RIGHT_UP,
            K_CG_EVENT_RIGHT_DRAGGED,
            K_CG_MOUSE_BUTTON_RIGHT,
        ),
        MouseButton::Middle => (
            K_CG_EVENT_OTHER_DOWN,
            K_CG_EVENT_OTHER_UP,
            K_CG_EVENT_OTHER_DRAGGED,
            K_CG_MOUSE_BUTTON_CENTER,
        ),
    }
}

struct AxSnapshot {
    elements: HashMap<String, CfOwned>,
}

#[derive(Deserialize)]
struct RawRunningApp {
    pid: i32,
    name: Option<String>,
    #[serde(rename = "bundleId")]
    bundle_id: Option<String>,
    #[serde(rename = "bundlePath")]
    bundle_path: Option<String>,
    #[serde(rename = "executablePath")]
    executable_path: Option<String>,
    regular: bool,
    frontmost: bool,
}

pub struct MacosBackend {
    snapshots: Mutex<HashMap<String, AxSnapshot>>,
    next_snap_id: AtomicU64,
}

impl MacosBackend {
    pub fn new() -> Self {
        Self {
            snapshots: Mutex::new(HashMap::new()),
            next_snap_id: AtomicU64::new(1),
        }
    }

    fn with_element<T, F>(&self, app_handle: &str, element_id: &str, f: F) -> Result<T, CuaError>
    where
        F: FnOnce(AXUIElementRef) -> Result<T, CuaError>,
    {
        let guard = self.snapshots.lock().map_err(|_| {
            CuaError::new(CuaErrorCode::InternalError, "AX snapshot mutex poisoned")
        })?;
        let snap = guard.get(app_handle).ok_or_else(|| {
            CuaError::new(
                CuaErrorCode::StaleSnapshot,
                "No AX snapshot exists for this appHandle; call ax_tree first",
            )
        })?;
        let el = snap.elements.get(element_id).ok_or_else(|| {
            CuaError::new(
                CuaErrorCode::StaleSnapshot,
                format!("Unknown or stale elementId `{element_id}`; call ax_tree to refresh"),
            )
        })?;
        f(el.as_ptr())
    }

    fn make_event_source(&self) -> Result<CfOwned, CuaError> {
        let src = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_HID_SYSTEM) };
        CfOwned::from_owned(src).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create CGEventSource")
        })
    }

    fn find_app_ax_windows(&self, pid: i32, cfg: &CuaConfig) -> Result<Vec<CfOwned>, CuaError> {
        let app_ptr = unsafe { AXUIElementCreateApplication(pid) };
        let app = CfOwned::from_owned(app_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "AXUIElementCreateApplication returned null")
        })?;
        let _timeout_rc = unsafe { AXUIElementSetMessagingTimeout(app.as_ptr(), cfg.ax_timeout_secs) };
        let Some(win_arr) = ax_copy_attr(app.as_ptr(), "AXWindows")? else {
            return Ok(Vec::new());
        };
        unsafe {
            if CFGetTypeID(win_arr.as_ptr()) != CFArrayGetTypeID() {
                return Ok(Vec::new());
            }
            let count = CFArrayGetCount(win_arr.as_ptr());
            let mut out = Vec::new();
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(win_arr.as_ptr(), i);
                if let Some(retained) = CfOwned::retained(item) {
                    out.push(retained);
                }
            }
            Ok(out)
        }
    }
}

impl Default for MacosBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn read_bundle_metadata(bundle_path: &Path) -> Option<InstalledAppInfo> {
    let plist_path = bundle_path.join("Contents/Info.plist");
    let bytes = fs::read(&plist_path).ok()?;
    let data_ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), bytes.len() as isize) };
    let data = CfOwned::from_owned(data_ptr)?;
    let mut err: CFTypeRef = ptr::null();
    let plist_ptr = unsafe {
        CFPropertyListCreateWithData(
            ptr::null(),
            data.as_ptr(),
            K_CF_PROPERTY_LIST_IMMUTABLE,
            ptr::null_mut(),
            &mut err,
        )
    };
    if !err.is_null() {
        unsafe {
            CFRelease(err);
        }
    }
    let plist = CfOwned::from_owned(plist_ptr)?;
    unsafe {
        if CFGetTypeID(plist.as_ptr()) != CFDictionaryGetTypeID() {
            return None;
        }
    }
    let fallback_name = bundle_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = cf_to_string(cf_dict_get(plist.as_ptr(), "CFBundleDisplayName"))
        .or_else(|| cf_to_string(cf_dict_get(plist.as_ptr(), "CFBundleName")))
        .unwrap_or(fallback_name);
    let bundle_id = cf_to_string(cf_dict_get(plist.as_ptr(), "CFBundleIdentifier"));
    let exec_name = cf_to_string(cf_dict_get(plist.as_ptr(), "CFBundleExecutable"));
    let executable_path = exec_name
        .map(|e| bundle_path.join("Contents/MacOS").join(e))
        .map(|p| p.to_string_lossy().into_owned());
    Some(InstalledAppInfo {
        name,
        bundle_id,
        bundle_path: bundle_path.to_string_lossy().into_owned(),
        executable_path,
    })
}

fn scan_app_bundles(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("app") && path.is_dir() {
            out.push(path);
        } else if depth > 1 && path.is_dir() {
            scan_app_bundles(&path, depth - 1, out);
        }
    }
}

struct WalkCtx<'a> {
    snapshot_id: &'a str,
    max_elements: usize,
    max_depth: usize,
    include_menus: bool,
    details: bool,
    prune_bounds: Option<WindowBounds>,
    nodes: Vec<AxNode>,
    elements: HashMap<String, CfOwned>,
    truncated: bool,
    has_unreadable: bool,
    counter: usize,
}

fn walk_ax_node(el: AXUIElementRef, depth: usize, parent_id: Option<&str>, ctx: &mut WalkCtx<'_>) {
    if ctx.nodes.len() >= ctx.max_elements {
        ctx.truncated = true;
        return;
    }
    let role = ax_copy_attr(el, "AXRole")
        .ok()
        .flatten()
        .and_then(|v| cf_to_string(v.as_ptr()))
        .unwrap_or_else(|| "Unknown".to_string());

    if !ctx.include_menus && role == "AXMenu" {
        return;
    }

    let bounds_probe = if ctx.details {
        ax_element_bounds_probe(el)
    } else {
        AxBoundsProbe::Missing
    };
    let bounds = match bounds_probe {
        AxBoundsProbe::Valid(b) => Some(b),
        AxBoundsProbe::ZeroArea | AxBoundsProbe::Missing => None,
    };

    let children_result = if depth < ctx.max_depth {
        Some(copy_ax_children(el))
    } else {
        None
    };

    let (children_opt, children_unreadable) = match children_result {
        Some(Ok(Some(children))) => {
            let count = unsafe {
                if CFGetTypeID(children.as_ptr()) == CFArrayGetTypeID() {
                    CFArrayGetCount(children.as_ptr())
                } else {
                    0
                }
            };
            (if count > 0 { Some((children, count)) } else { None }, false)
        }
        Some(Ok(None)) | None => (None, false),
        Some(Err(_)) => (None, true),
    };

    if children_unreadable {
        ctx.has_unreadable = true;
    }

    // Prune zero-area or off-window leaf nodes when window bounds are known and details are requested.
    if depth > 0 && ctx.details && children_opt.is_none() && !children_unreadable {
        if let Some(win_b) = ctx.prune_bounds {
            let should_prune = match bounds_probe {
                AxBoundsProbe::ZeroArea => true,
                AxBoundsProbe::Valid(b) => !bounds_intersect(&b, &win_b),
                AxBoundsProbe::Missing => false,
            };
            if should_prune {
                return;
            }
        }
    }

    let subrole = ax_copy_attr(el, "AXSubrole")
        .ok()
        .flatten()
        .and_then(|v| cf_to_string(v.as_ptr()));
    let title = ax_copy_attr(el, "AXTitle")
        .ok()
        .flatten()
        .and_then(|v| cf_to_string(v.as_ptr()));
    let description = ax_copy_attr(el, "AXDescription")
        .ok()
        .flatten()
        .and_then(|v| cf_to_string(v.as_ptr()));
    let placeholder = ax_copy_attr(el, "AXPlaceholderValue")
        .ok()
        .flatten()
        .and_then(|v| cf_to_string(v.as_ptr()));
    let value = ax_copy_attr(el, "AXValue")
        .ok()
        .flatten()
        .and_then(|v| ax_value_preview(v.as_ptr()));
    let identifier = if ctx.details {
        ax_copy_attr(el, "AXIdentifier")
            .ok()
            .flatten()
            .and_then(|v| cf_to_string(v.as_ptr()))
    } else {
        None
    };
    let enabled = ax_copy_attr(el, "AXEnabled")
        .ok()
        .flatten()
        .and_then(|v| cf_to_bool(v.as_ptr()));
    let focused = ax_copy_attr(el, "AXFocused")
        .ok()
        .flatten()
        .and_then(|v| cf_to_bool(v.as_ptr()));
    let selected = ax_copy_attr(el, "AXSelected")
        .ok()
        .flatten()
        .and_then(|v| cf_to_bool(v.as_ptr()));
    let editable = ax_is_attr_settable(el, "AXValue");
    let actions = if ctx.details {
        ax_actions_raw(el)
    } else {
        Vec::new()
    };

    ctx.counter += 1;
    let element_id = format!("{}:e{}", ctx.snapshot_id, ctx.counter);
    if let Some(retained) = CfOwned::retained(el) {
        ctx.elements.insert(element_id.clone(), retained);
    }
    ctx.nodes.push(AxNode {
        element_id: element_id.clone(),
        parent_id: parent_id.map(str::to_string),
        depth,
        role,
        subrole,
        title,
        value,
        description,
        placeholder,
        identifier,
        enabled,
        focused,
        selected,
        editable,
        bounds,
        actions,
    });

    if let Some((children, count)) = children_opt {
        for i in 0..count {
            if ctx.nodes.len() >= ctx.max_elements {
                ctx.truncated = true;
                break;
            }
            let child = unsafe { CFArrayGetValueAtIndex(children.as_ptr(), i) };
            if !child.is_null() {
                walk_ax_node(child, depth + 1, Some(&element_id), ctx);
            }
        }
    }
}

impl PlatformBackend for MacosBackend {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    fn permission_flags(&self) -> PermissionFlags {
        let accessibility = unsafe { AXIsProcessTrusted() };
        let screen_recording = unsafe { CGPreflightScreenCaptureAccess() };
        PermissionFlags {
            accessibility,
            screen_recording,
        }
    }

    fn session_locked(&self) -> bool {
        let dict_ptr = unsafe { CGSessionCopyCurrentDictionary() };
        let Some(dict) = CfOwned::from_owned(dict_ptr) else {
            return true;
        };
        let locked = cf_to_bool(cf_dict_get(dict.as_ptr(), "CGSSessionScreenIsLocked")).unwrap_or(false);
        let on_console = cf_to_bool(cf_dict_get(dict.as_ptr(), "kCGSessionOnConsoleKey")).unwrap_or(true);
        locked || !on_console
    }

    fn frontmost_pid(&self) -> Option<i32> {
        let pid = unsafe { ha_cua_frontmost_pid() };
        if pid > 0 { Some(pid) } else { None }
    }

    fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError> {
        let mut json_ptr: *mut c_char = ptr::null_mut();
        let mut json_len: usize = 0;
        let rc = unsafe { ha_cua_list_running_apps(&mut json_ptr, &mut json_len) };
        if rc != 0 || json_ptr.is_null() {
            return Err(CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to enumerate running apps (rc={rc})"),
            ));
        }
        let bytes = unsafe { std::slice::from_raw_parts(json_ptr as *const u8, json_len) };
        let parsed: Result<Vec<RawRunningApp>, _> = serde_json::from_slice(bytes);
        unsafe {
            ha_cua_free_buf(json_ptr.cast());
        }
        let items = parsed.map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to parse running apps JSON: {err}"),
            )
        })?;
        Ok(items
            .into_iter()
            .map(|r| AppInfo {
                pid: r.pid,
                name: r.name,
                bundle_id: r.bundle_id,
                bundle_path: r.bundle_path,
                executable_path: r.executable_path,
                regular: r.regular,
                frontmost: r.frontmost,
            })
            .collect())
    }

    fn find_installed_apps(&self, query: &str, max_matches: usize) -> Result<Vec<InstalledAppInfo>, CuaError> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Err(CuaError::invalid("find_apps `query` must be non-empty"));
        }
        let mut roots = vec![
            (PathBuf::from("/Applications"), 2usize),
            (PathBuf::from("/System/Applications"), 2usize),
            (PathBuf::from("/System/Applications/Utilities"), 2usize),
            (PathBuf::from("/System/Library/CoreServices"), 1usize),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push((PathBuf::from(home).join("Applications"), 2usize));
        }
        let mut bundles = Vec::new();
        for (root, depth) in &roots {
            scan_app_bundles(root, *depth, &mut bundles);
        }
        bundles.sort();
        bundles.dedup();

        let mut matches = Vec::new();
        for path in bundles {
            if let Some(info) = read_bundle_metadata(&path) {
                let hit_name = info.name.to_ascii_lowercase().contains(&q);
                let hit_bundle = info
                    .bundle_id
                    .as_deref()
                    .map(|b| b.to_ascii_lowercase().contains(&q))
                    .unwrap_or(false);
                let hit_path = info.bundle_path.to_ascii_lowercase().contains(&q);
                if hit_name || hit_bundle || hit_path {
                    matches.push(info);
                    if matches.len() >= max_matches {
                        break;
                    }
                }
            }
        }
        Ok(matches)
    }

    fn process_identity(&self, pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError> {
        let mut sec: u64 = 0;
        let mut usec: u64 = 0;
        let mut path_buf = vec![0u8; 4096];
        let mut err_no: i32 = 0;
        let rc = unsafe {
            ha_cua_proc_identity(
                pid,
                &mut sec,
                &mut usec,
                path_buf.as_mut_ptr() as *mut c_char,
                path_buf.len(),
                &mut err_no,
            )
        };
        if rc != 0 {
            let code = if err_no == libc::ESRCH {
                CuaErrorCode::AppUnavailable
            } else {
                CuaErrorCode::StaleApp
            };
            return Err(CuaError::new(
                code,
                format!("Cannot inspect process {pid} (errno {err_no})"),
            ));
        }
        let exec_path = read_c_err(&path_buf);
        let opt_exec = if exec_path.is_empty() {
            None
        } else {
            Some(exec_path)
        };
        Ok((
            ProcessIdentity {
                pid,
                started_secs: sec,
                started_usecs: usec,
            },
            opt_exec,
        ))
    }

    fn activate_app(&self, pid: i32) -> Result<(), CuaError> {
        let mut err_buf = vec![0u8; 512];
        let rc = unsafe { ha_cua_activate_app(pid, err_buf.as_mut_ptr() as *mut c_char, err_buf.len()) };
        if rc != 0 {
            let msg = read_c_err(&err_buf);
            let code = if rc == 1 {
                CuaErrorCode::AppUnavailable
            } else {
                CuaErrorCode::InternalError
            };
            return Err(CuaError::new(code, msg));
        }
        Ok(())
    }

    fn unhide_app(&self, pid: i32) -> Result<(), CuaError> {
        let mut err_buf = vec![0u8; 512];
        let rc = unsafe { ha_cua_unhide_app(pid, err_buf.as_mut_ptr() as *mut c_char, err_buf.len()) };
        if rc != 0 {
            return Err(CuaError::new(CuaErrorCode::AppUnavailable, read_c_err(&err_buf)));
        }
        Ok(())
    }

    fn launch_app(&self, app_path: &str, activate: bool, timeout_ms: i32) -> Result<i32, CuaError> {
        let cs = CString::new(app_path).map_err(|_| CuaError::invalid("appPath contains NUL byte"))?;
        let mut pid: i32 = -1;
        let mut err_buf = vec![0u8; 512];
        let rc = unsafe {
            ha_cua_launch_app(
                cs.as_ptr(),
                if activate { 1 } else { 0 },
                timeout_ms,
                &mut pid,
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
            )
        };
        if rc != 0 || pid <= 0 {
            return Err(CuaError::new(
                CuaErrorCode::AppUnavailable,
                format!("Launch failed: {}", read_c_err(&err_buf)),
            ));
        }
        Ok(pid)
    }

    fn list_windows(&self, pid: i32, on_screen_only: bool) -> Result<Vec<WindowInfo>, CuaError> {
        let option = if on_screen_only {
            K_CG_WINDOW_LIST_ON_SCREEN_ONLY
        } else {
            K_CG_WINDOW_LIST_ALL
        };
        let arr_ptr = unsafe { CGWindowListCopyWindowInfo(option, K_CG_NULL_WINDOW_ID) };
        let Some(arr) = CfOwned::from_owned(arr_ptr) else {
            return Ok(Vec::new());
        };
        let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
        let mut out = Vec::new();
        for i in 0..count {
            let dict = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), i) };
            if dict.is_null() {
                continue;
            }
            let owner = cf_to_i64(cf_dict_get(dict, "kCGWindowOwnerPID")).unwrap_or(-1) as i32;
            if owner != pid {
                continue;
            }
            let layer = cf_to_i64(cf_dict_get(dict, "kCGWindowLayer")).unwrap_or(0) as i32;
            let wid = cf_to_i64(cf_dict_get(dict, "kCGWindowNumber")).unwrap_or(0);
            if wid <= 0 {
                continue;
            }
            let bounds_dict = cf_dict_get(dict, "kCGWindowBounds");
            let mut rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            let ok_rect = unsafe { !bounds_dict.is_null() && CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut rect) };
            if !ok_rect {
                continue;
            }
            let bounds = WindowBounds {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width,
                height: rect.size.height,
            };
            if !bounds.is_valid() {
                continue;
            }
            let title = cf_to_string(cf_dict_get(dict, "kCGWindowName"));
            let on_screen = cf_to_bool(cf_dict_get(dict, "kCGWindowIsOnscreen")).unwrap_or(false);
            out.push(WindowInfo {
                window_id: wid as u32,
                owner_pid: owner,
                title,
                bounds,
                layer,
                on_screen,
            });
        }
        Ok(out)
    }

    fn owned_window(&self, pid: i32, window_id: u32) -> Result<WindowInfo, CuaError> {
        let windows = self.list_windows(pid, false)?;
        windows
            .into_iter()
            .find(|w| w.window_id == window_id)
            .ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::WindowUnavailable,
                    format!("Window {window_id} is not owned by pid {pid}"),
                )
            })
    }

    fn show_window(&self, pid: i32, window_id: Option<u32>) -> Result<Option<u32>, CuaError> {
        self.unhide_app(pid)?;
        let cfg = CuaConfig::default();
        let ax_windows = self.find_app_ax_windows(pid, &cfg)?;
        let mut selected: Option<(CfOwned, Option<u32>)> = None;
        for win in ax_windows {
            let wid = ax_window_id_of(win.as_ptr());
            if let Some(target) = window_id {
                if wid == Some(target) {
                    selected = Some((win, wid));
                    break;
                }
            } else if selected.is_none() {
                selected = Some((win, wid));
            }
        }
        if let Some((win, wid)) = selected {
            let attr = cf_string("AXMinimized")?;
            let rc = unsafe { AXUIElementSetAttributeValue(win.as_ptr(), attr.as_ptr(), kCFBooleanFalse) };
            if rc != 0 && rc != -25205 && rc != -25212 {
                return Err(CuaError::new(
                    CuaErrorCode::WindowUnavailable,
                    format!("Failed to clear AXMinimized (AXError {rc})"),
                ));
            }
            return Ok(wid);
        }
        Ok(None)
    }

    fn ax_tree(
        &self,
        app_handle: &str,
        pid: i32,
        opts: &AxQueryOptions,
        cfg: &CuaConfig,
    ) -> Result<AxTreeResult, CuaError> {
        let app_ptr = unsafe { AXUIElementCreateApplication(pid) };
        let app = CfOwned::from_owned(app_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "AXUIElementCreateApplication returned null")
        })?;
        let _timeout_rc = unsafe { AXUIElementSetMessagingTimeout(app.as_ptr(), cfg.ax_timeout_secs) };

        let root_el = if let Some(target_wid) = opts.window_id {
            let ax_wins = self.find_app_ax_windows(pid, cfg)?;
            let matched = ax_wins
                .into_iter()
                .find(|w| ax_window_id_of(w.as_ptr()) == Some(target_wid))
                .ok_or_else(|| {
                    CuaError::new(
                        CuaErrorCode::WindowUnavailable,
                        format!("AX window not found for windowId {target_wid}"),
                    )
                })?;
            matched
        } else {
            app
        };

        // Only prune against a single scoped window's bounds so multi-window app walks never drop valid leaves.
        let prune_bounds = if let Some(target_wid) = opts.window_id {
            ax_element_bounds_raw(root_el.as_ptr())
                .or_else(|| self.owned_window(pid, target_wid).ok().map(|w| w.bounds))
        } else {
            None
        };
        let quality_bounds = prune_bounds.or_else(|| {
            ax_copy_attr(root_el.as_ptr(), "AXFocusedWindow")
                .ok()
                .flatten()
                .and_then(|w| ax_element_bounds_raw(w.as_ptr()))
                .or_else(|| {
                    ax_copy_attr(root_el.as_ptr(), "AXMainWindow")
                        .ok()
                        .flatten()
                        .and_then(|w| ax_element_bounds_raw(w.as_ptr()))
                })
        });

        let seq = self.next_snap_id.fetch_add(1, Ordering::Relaxed);
        let snapshot_id = format!("s{seq}");
        let mut ctx = WalkCtx {
            snapshot_id: &snapshot_id,
            max_elements: opts.max_elements,
            max_depth: opts.max_depth,
            include_menus: opts.include_menus,
            details: opts.details,
            prune_bounds,
            nodes: Vec::new(),
            elements: HashMap::new(),
            truncated: false,
            has_unreadable: false,
            counter: 0,
        };
        walk_ax_node(root_el.as_ptr(), 0, None, &mut ctx);
        let nodes = ctx.nodes;
        let elements = ctx.elements;
        let truncated = ctx.truncated;
        let has_unreadable_elements = ctx.has_unreadable;
        let frontmost_matches = self.frontmost_pid() == Some(pid);
        let quality = compute_observation_quality(
            &nodes,
            quality_bounds,
            opts.details,
            truncated,
            has_unreadable_elements,
            frontmost_matches,
        );

        let result = AxTreeResult {
            snapshot_id,
            window_id: opts.window_id.or_else(|| ax_window_id_of(root_el.as_ptr())),
            nodes,
            truncated,
            has_unreadable_elements,
            quality,
        };

        let mut guard = self.snapshots.lock().map_err(|_| {
            CuaError::new(CuaErrorCode::InternalError, "AX snapshot mutex poisoned")
        })?;
        guard.insert(app_handle.to_string(), AxSnapshot { elements });
        Ok(result)
    }

    fn clear_ax_snapshot(&self, app_handle: &str) {
        if let Ok(mut guard) = self.snapshots.lock() {
            guard.remove(app_handle);
        }
    }

    fn ax_element_bounds(&self, app_handle: &str, element_id: &str) -> Result<Option<WindowBounds>, CuaError> {
        self.with_element(app_handle, element_id, |el| Ok(ax_element_bounds_raw(el)))
    }

    fn ax_enclosing_window_bounds(
        &self,
        app_handle: &str,
        _pid: i32,
        element_id: &str,
    ) -> Result<(Option<u32>, Option<WindowBounds>), CuaError> {
        self.with_element(app_handle, element_id, |el| {
            let wid = ax_window_id_of(el);
            let win_bounds = ax_copy_attr(el, "AXWindow")?
                .and_then(|w| ax_element_bounds_raw(w.as_ptr()))
                .or_else(|| ax_element_bounds_raw(el));
            Ok((wid, win_bounds))
        })
    }

    fn ax_window_bounds(&self, pid: i32, window_id: u32, cfg: &CuaConfig) -> Result<Option<WindowBounds>, CuaError> {
        let ax_wins = self.find_app_ax_windows(pid, cfg)?;
        for win in ax_wins {
            if ax_window_id_of(win.as_ptr()) == Some(window_id) {
                return Ok(ax_element_bounds_raw(win.as_ptr()));
            }
        }
        Ok(None)
    }

    fn ax_list_actions(&self, app_handle: &str, element_id: &str) -> Result<Vec<String>, CuaError> {
        self.with_element(app_handle, element_id, |el| Ok(ax_actions_raw(el)))
    }

    fn ax_perform_action(&self, app_handle: &str, element_id: &str, action: &str) -> Result<(), CuaError> {
        let act = cf_string(action)?;
        self.with_element(app_handle, element_id, |el| {
            let rc = unsafe { AXUIElementPerformAction(el, act.as_ptr()) };
            if rc == 0 {
                Ok(())
            } else {
                Err(CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("AX action `{action}` failed with AXError {rc}"),
                ))
            }
        })
    }

    fn ax_invoke_default(&self, app_handle: &str, element_id: &str) -> Result<String, CuaError> {
        let actions = self.ax_list_actions(app_handle, element_id)?;
        let preferred = ["AXPress", "AXConfirm", "AXOpen", "AXRaise"];
        let chosen = preferred
            .iter()
            .copied()
            .find(|p| actions.iter().any(|a| a == p))
            .ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("Element has no default invocable action (available: {actions:?})"),
                )
            })?;
        self.ax_perform_action(app_handle, element_id, chosen)?;
        Ok(chosen.to_string())
    }

    fn ax_set_value(&self, app_handle: &str, element_id: &str, value: &Value) -> Result<(), CuaError> {
        let attr = cf_string("AXValue")?;
        let cf_val: CfOwned = match value {
            Value::String(s) => cf_string(s)?,
            Value::Bool(b) => {
                let raw = unsafe { if *b { kCFBooleanTrue } else { kCFBooleanFalse } };
                CfOwned::retained(raw).ok_or_else(|| {
                    CuaError::new(CuaErrorCode::InternalError, "CFBoolean retain failed")
                })?
            }
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    let raw = unsafe {
                        CFNumberCreate(ptr::null(), K_CF_NUMBER_SINT64_TYPE, (&i as *const i64).cast())
                    };
                    CfOwned::from_owned(raw).ok_or_else(|| {
                        CuaError::new(CuaErrorCode::InternalError, "CFNumber allocation failed")
                    })?
                } else {
                    let f = n.as_f64().unwrap_or(0.0);
                    let raw = unsafe {
                        CFNumberCreate(ptr::null(), K_CF_NUMBER_FLOAT64_TYPE, (&f as *const f64).cast())
                    };
                    CfOwned::from_owned(raw).ok_or_else(|| {
                        CuaError::new(CuaErrorCode::InternalError, "CFNumber allocation failed")
                    })?
                }
            }
            _ => {
                return Err(CuaError::invalid(
                    "set_value expects string, number, or boolean `value`",
                ));
            }
        };
        self.with_element(app_handle, element_id, |el| {
            let rc = unsafe { AXUIElementSetAttributeValue(el, attr.as_ptr(), cf_val.as_ptr()) };
            if rc == 0 {
                Ok(())
            } else {
                Err(CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("AX setValue failed with AXError {rc}"),
                ))
            }
        })
    }

    fn ax_select_text(
        &self,
        app_handle: &str,
        element_id: &str,
        text: Option<&str>,
        start: Option<usize>,
        length: Option<usize>,
    ) -> Result<(), CuaError> {
        let range = if let Some(needle) = text {
            let current = self.with_element(app_handle, element_id, |el| {
                Ok(ax_copy_attr(el, "AXValue")?
                    .and_then(|v| cf_to_string(v.as_ptr()))
                    .unwrap_or_default())
            })?;
            let byte_idx = current.find(needle).ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("Text `{needle}` not found in element value"),
                )
            })?;
            let utf16_start = current[..byte_idx].encode_utf16().count();
            let utf16_len = needle.encode_utf16().count();
            CFRange {
                location: utf16_start as isize,
                length: utf16_len as isize,
            }
        } else {
            let loc = start.ok_or_else(|| {
                CuaError::invalid("select_text requires either `text` or (`start`, `length`)")
            })?;
            let len = length.unwrap_or(0);
            CFRange {
                location: loc as isize,
                length: len as isize,
            }
        };
        let range_val_ptr = unsafe { AXValueCreate(K_AX_VALUE_CFRANGE, (&range as *const CFRange).cast()) };
        let range_val = CfOwned::from_owned(range_val_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to allocate AXValue CFRange")
        })?;
        let attr = cf_string("AXSelectedTextRange")?;
        self.with_element(app_handle, element_id, |el| {
            let rc = unsafe { AXUIElementSetAttributeValue(el, attr.as_ptr(), range_val.as_ptr()) };
            if rc == 0 {
                Ok(())
            } else {
                Err(CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("select_text failed with AXError {rc}"),
                ))
            }
        })
    }

    fn mouse_move(&self, pid: i32, x: f64, y: f64, use_system_input: bool) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let pt = CGPoint { x, y };
        let ev_ptr = unsafe {
            CGEventCreateMouseEvent(src.as_ptr(), K_CG_EVENT_MOUSE_MOVED, pt, K_CG_MOUSE_BUTTON_LEFT)
        };
        let ev = CfOwned::from_owned(ev_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create mouse move CGEvent")
        })?;
        post_event(pid, ev.as_ptr(), use_system_input);
        Ok(())
    }

    fn mouse_click(&self, pid: i32, opts: &ClickOptions) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let (down_type, up_type, _, btn) = mouse_codes(opts.button);
        let pt = CGPoint { x: opts.x, y: opts.y };
        let clicks = opts.click_count.clamp(1, 2);

        for c in 1..=clicks {
            let down_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), down_type, pt, btn) };
            let down = CfOwned::from_owned(down_ptr).ok_or_else(|| {
                CuaError::new(CuaErrorCode::InternalError, "Failed to create mouse down CGEvent")
            })?;
            unsafe {
                CGEventSetIntegerValueField(down.as_ptr(), K_CG_MOUSE_EVENT_CLICK_STATE, c as i64);
                CGEventSetFlags(down.as_ptr(), opts.modifiers_mask);
            }
            post_event(pid, down.as_ptr(), opts.use_system_input);
            if opts.hold_ms > 0 {
                thread::sleep(Duration::from_millis(opts.hold_ms));
            }
            let up_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), up_type, pt, btn) };
            let up = CfOwned::from_owned(up_ptr).ok_or_else(|| {
                CuaError::new(CuaErrorCode::InternalError, "Failed to create mouse up CGEvent")
            })?;
            unsafe {
                CGEventSetIntegerValueField(up.as_ptr(), K_CG_MOUSE_EVENT_CLICK_STATE, c as i64);
                CGEventSetFlags(up.as_ptr(), opts.modifiers_mask);
            }
            post_event(pid, up.as_ptr(), opts.use_system_input);
            if c < clicks {
                thread::sleep(Duration::from_millis(40));
            }
        }
        Ok(())
    }

    fn mouse_button_event(
        &self,
        pid: i32,
        button: MouseButton,
        x: f64,
        y: f64,
        down: bool,
        use_system_input: bool,
    ) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let (down_type, up_type, _, btn) = mouse_codes(button);
        let ev_type = if down { down_type } else { up_type };
        let ev_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), ev_type, CGPoint { x, y }, btn) };
        let ev = CfOwned::from_owned(ev_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create mouse button CGEvent")
        })?;
        post_event(pid, ev.as_ptr(), use_system_input);
        Ok(())
    }

    fn mouse_scroll(
        &self,
        pid: i32,
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
        use_system_input: bool,
    ) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let ev_ptr = unsafe {
            CGEventCreateScrollWheelEvent(src.as_ptr(), K_CG_SCROLL_UNIT_LINE, 2, dy, dx)
        };
        let ev = CfOwned::from_owned(ev_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create scroll CGEvent")
        })?;
        unsafe {
            CGEventSetLocation(ev.as_ptr(), CGPoint { x, y });
        }
        post_event(pid, ev.as_ptr(), use_system_input);
        Ok(())
    }

    fn mouse_drag(&self, pid: i32, opts: &DragOptions) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let (down_type, up_type, drag_type, btn) = mouse_codes(opts.button);
        let start = CGPoint {
            x: opts.from_x,
            y: opts.from_y,
        };
        let down_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), down_type, start, btn) };
        let down = CfOwned::from_owned(down_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create drag down CGEvent")
        })?;
        unsafe {
            CGEventSetFlags(down.as_ptr(), opts.modifiers_mask);
        }
        post_event(pid, down.as_ptr(), opts.use_system_input);

        let steps = opts.steps.max(1);
        let sleep_ms = opts.duration_ms / (steps as u64);
        for i in 1..=steps {
            let t = (i as f64) / (steps as f64);
            let cur = CGPoint {
                x: opts.from_x + (opts.to_x - opts.from_x) * t,
                y: opts.from_y + (opts.to_y - opts.from_y) * t,
            };
            let drag_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), drag_type, cur, btn) };
            let drag = CfOwned::from_owned(drag_ptr).ok_or_else(|| {
                CuaError::new(CuaErrorCode::InternalError, "Failed to create drag move CGEvent")
            })?;
            unsafe {
                CGEventSetFlags(drag.as_ptr(), opts.modifiers_mask);
            }
            post_event(pid, drag.as_ptr(), opts.use_system_input);
            if sleep_ms > 0 {
                thread::sleep(Duration::from_millis(sleep_ms));
            }
        }

        let end = CGPoint {
            x: opts.to_x,
            y: opts.to_y,
        };
        let up_ptr = unsafe { CGEventCreateMouseEvent(src.as_ptr(), up_type, end, btn) };
        let up = CfOwned::from_owned(up_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create drag up CGEvent")
        })?;
        unsafe {
            CGEventSetFlags(up.as_ptr(), opts.modifiers_mask);
        }
        post_event(pid, up.as_ptr(), opts.use_system_input);
        Ok(())
    }

    fn type_text(&self, pid: i32, text: &str, use_system_input: bool) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        for chunk in utf16.chunks(20) {
            let down_ptr = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 0, true) };
            let down = CfOwned::from_owned(down_ptr).ok_or_else(|| {
                CuaError::new(CuaErrorCode::InternalError, "Failed to create key down CGEvent")
            })?;
            unsafe {
                CGEventKeyboardSetUnicodeString(down.as_ptr(), chunk.len(), chunk.as_ptr());
            }
            post_event(pid, down.as_ptr(), use_system_input);

            let up_ptr = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), 0, false) };
            let up = CfOwned::from_owned(up_ptr).ok_or_else(|| {
                CuaError::new(CuaErrorCode::InternalError, "Failed to create key up CGEvent")
            })?;
            unsafe {
                CGEventKeyboardSetUnicodeString(up.as_ptr(), chunk.len(), chunk.as_ptr());
            }
            post_event(pid, up.as_ptr(), use_system_input);
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn key_event(
        &self,
        pid: i32,
        keycode: u16,
        modifiers_mask: u64,
        down: bool,
        use_system_input: bool,
    ) -> Result<(), CuaError> {
        let src = self.make_event_source()?;
        let ev_ptr = unsafe { CGEventCreateKeyboardEvent(src.as_ptr(), keycode, down) };
        let ev = CfOwned::from_owned(ev_ptr).ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "Failed to create keyboard CGEvent")
        })?;
        unsafe {
            CGEventSetFlags(ev.as_ptr(), modifiers_mask);
        }
        post_event(pid, ev.as_ptr(), use_system_input);
        Ok(())
    }

    fn paste_text(&self, pid: i32, text: &str, cfg: &CuaConfig) -> Result<(), CuaError> {
        let mut prev_ptr: *mut c_char = ptr::null_mut();
        let mut prev_len: usize = 0;
        let mut prev_change: i64 = 0;
        let mut has_prev: i32 = 0;
        let mut err_buf = vec![0u8; 512];
        let read_rc = unsafe {
            ha_cua_pasteboard_read_text(
                cfg.max_clipboard_bytes,
                &mut prev_ptr,
                &mut prev_len,
                &mut prev_change,
                &mut has_prev,
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
            )
        };
        if read_rc == -2 {
            return Err(CuaError::new(
                CuaErrorCode::ClipboardLimitExceeded,
                read_c_err(&err_buf),
            ));
        }
        if read_rc != 0 {
            return Err(CuaError::new(
                CuaErrorCode::InternalError,
                read_c_err(&err_buf),
            ));
        }
        let prev_text = if has_prev != 0 && !prev_ptr.is_null() {
            let bytes = unsafe { std::slice::from_raw_parts(prev_ptr as *const u8, prev_len) };
            let s = String::from_utf8_lossy(bytes).into_owned();
            unsafe {
                ha_cua_free_buf(prev_ptr.cast());
            }
            Some(s)
        } else {
            None
        };

        let mut new_change: i64 = 0;
        let write_rc = unsafe {
            ha_cua_pasteboard_write_text(
                text.as_ptr() as *const c_char,
                text.len(),
                &mut new_change,
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
            )
        };
        if write_rc != 0 {
            return Err(CuaError::new(
                CuaErrorCode::InternalError,
                read_c_err(&err_buf),
            ));
        }

        // Send Cmd+V (keycode 9 = 'v', command mask = 0x0010_0000).
        // Use HID system input when target app is frontmost so Qt/WeChat consumes the paste reliably.
        let use_sys = self.frontmost_pid() == Some(pid);
        let paste_res = self
            .key_event(pid, 9, 0x0010_0000, true, use_sys)
            .and_then(|()| self.key_event(pid, 9, 0x0010_0000, false, use_sys));

        if paste_res.is_ok() {
            thread::sleep(Duration::from_millis(cfg.paste_wait_ms));
        }

        let mut restore_change: i64 = 0;
        if let Some(old) = prev_text {
            let restore_rc = unsafe {
                ha_cua_pasteboard_write_text(
                    old.as_ptr() as *const c_char,
                    old.len(),
                    &mut restore_change,
                    err_buf.as_mut_ptr() as *mut c_char,
                    err_buf.len(),
                )
            };
            if restore_rc != 0 {
                return Err(CuaError::new(
                    CuaErrorCode::InternalError,
                    format!("Failed to restore clipboard: {}", read_c_err(&err_buf)),
                ));
            }
        } else {
            unsafe {
                ha_cua_pasteboard_clear();
            }
        }

        paste_res
    }

    fn capture_window_png(&self, pid: i32, opts: &CaptureOptions) -> Result<ScreenshotPayload, CuaError> {
        let mut png_ptr: *mut u8 = ptr::null_mut();
        let mut png_len: usize = 0;
        let mut out_w: u32 = 0;
        let mut out_h: u32 = 0;
        let mut code_buf = vec![0u8; 64];
        let mut msg_buf = vec![0u8; 512];

        let rc = unsafe {
            ha_cua_capture_window_png(
                opts.window_id,
                pid,
                opts.expected_bounds.x,
                opts.expected_bounds.y,
                opts.expected_bounds.width,
                opts.expected_bounds.height,
                opts.long_edge,
                opts.max_bytes,
                opts.timeout_ms,
                &mut png_ptr,
                &mut png_len,
                &mut out_w,
                &mut out_h,
                code_buf.as_mut_ptr() as *mut c_char,
                code_buf.len(),
                msg_buf.as_mut_ptr() as *mut c_char,
                msg_buf.len(),
            )
        };
        if rc != 0 || png_ptr.is_null() {
            let code_str = read_c_err(&code_buf);
            let msg_str = read_c_err(&msg_buf);
            let code = match code_str.as_str() {
                "PERMISSION_DENIED" => CuaErrorCode::PermissionDenied,
                "WINDOW_UNAVAILABLE" => CuaErrorCode::WindowUnavailable,
                "WINDOW_CHANGED" => CuaErrorCode::WindowChanged,
                "CAPTURE_TIMEOUT" => CuaErrorCode::CaptureTimeout,
                "CAPTURE_TOO_LARGE" => CuaErrorCode::CaptureTooLarge,
                "INVALID_ARGUMENT" => CuaErrorCode::InvalidArgument,
                _ => CuaErrorCode::InternalError,
            };
            return Err(CuaError::new(code, msg_str));
        }

        let bytes = unsafe { std::slice::from_raw_parts(png_ptr, png_len) };
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        unsafe {
            ha_cua_free_buf(png_ptr.cast());
        }
        Ok(ScreenshotPayload {
            mime_type: "image/png".to_string(),
            data_base64: b64,
            pixel_width: out_w,
            pixel_height: out_h,
            window_id: opts.window_id,
            bounds: opts.expected_bounds,
            coordinate_space: "window-points".to_string(),
        })
    }

    fn ocr_png(&self, png_bytes: &[u8], window_bounds: WindowBounds) -> Result<OcrResult, CuaError> {
        if png_bytes.is_empty() {
            return Err(CuaError::invalid("ocr_png input `png_bytes` must be non-empty"));
        }
        if !window_bounds.is_valid() {
            return Err(CuaError::invalid("ocr_png `window_bounds` must have finite positive dimensions"));
        }
        let mut json_ptr: *mut c_char = ptr::null_mut();
        let mut json_len: usize = 0;
        let mut err_buf = vec![0u8; 512];
        let rc = unsafe {
            ha_cua_ocr_png(
                png_bytes.as_ptr(),
                png_bytes.len(),
                window_bounds.x,
                window_bounds.y,
                window_bounds.width,
                window_bounds.height,
                &mut json_ptr,
                &mut json_len,
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
            )
        };
        if rc != 0 || json_ptr.is_null() {
            let msg = read_c_err(&err_buf);
            let code = if rc == -1 {
                CuaErrorCode::InvalidArgument
            } else {
                CuaErrorCode::InternalError
            };
            return Err(CuaError::new(
                code,
                if msg.is_empty() {
                    format!("Vision OCR failed (rc={rc})")
                } else {
                    msg
                },
            ));
        }
        let bytes = unsafe { std::slice::from_raw_parts(json_ptr as *const u8, json_len) };
        let parsed: Result<OcrResult, _> = serde_json::from_slice(bytes);
        unsafe {
            ha_cua_free_buf(json_ptr.cast());
        }
        parsed.map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to parse Vision OCR JSON: {err}"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_node(id: &str, role: &str, bounds: Option<WindowBounds>) -> AxNode {
        AxNode {
            element_id: id.to_string(),
            parent_id: None,
            depth: 1,
            role: role.to_string(),
            subrole: None,
            title: None,
            value: None,
            description: None,
            placeholder: None,
            identifier: None,
            enabled: None,
            focused: None,
            selected: None,
            editable: None,
            bounds,
            actions: Vec::new(),
        }
    }

    #[test]
    fn observation_quality_detects_blind_spot_and_partial_bounds() {
        let win = WindowBounds {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let blind = compute_observation_quality(&[], Some(win), true, false, false, true);
        assert_eq!(blind.status, ObservationQualityStatus::AxBlindSpot);
        assert!(blind.needs_auxiliary_perception);
        assert_eq!(blind.interactive_count, 0);

        let b = Some(WindowBounds {
            x: 10.0,
            y: 10.0,
            width: 40.0,
            height: 20.0,
        });
        let nodes = vec![
            mk_node("e1", "AXButton", b),
            mk_node("e2", "AXButton", None),
            mk_node("e3", "AXButton", None),
        ];
        let partial = compute_observation_quality(&nodes, Some(win), true, false, false, true);
        assert_eq!(partial.status, ObservationQualityStatus::PartialBounds);
        assert!(partial.needs_auxiliary_perception);
        assert!(partial.missing_bounds_ratio > 0.35);

        let unfocused = compute_observation_quality(
            &[
                mk_node("e1", "AXButton", b),
                mk_node("e2", "AXButton", b),
                mk_node("e3", "AXButton", b),
            ],
            Some(win),
            true,
            false,
            false,
            false,
        );
        assert_eq!(unfocused.status, ObservationQualityStatus::WindowUnfocused);
        assert!(!unfocused.needs_auxiliary_perception);
    }

    #[test]
    fn observation_quality_skips_partial_bounds_without_details() {
        let win = WindowBounds {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let nodes = vec![
            mk_node("e1", "AXButton", None),
            mk_node("e2", "AXButton", None),
            mk_node("e3", "AXButton", None),
        ];
        let q = compute_observation_quality(&nodes, Some(win), false, false, false, true);
        assert_eq!(q.status, ObservationQualityStatus::Complete);
        assert_eq!(q.missing_bounds_ratio, 0.0);
        assert!(!q.needs_auxiliary_perception);
    }

    #[test]
    fn observation_quality_detects_truncated() {
        let win = WindowBounds {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let b = Some(WindowBounds {
            x: 10.0,
            y: 10.0,
            width: 40.0,
            height: 20.0,
        });
        let nodes = vec![
            mk_node("e1", "AXButton", b),
            mk_node("e2", "AXButton", b),
            mk_node("e3", "AXButton", b),
        ];
        let q = compute_observation_quality(&nodes, Some(win), true, true, true, true);
        assert_eq!(q.status, ObservationQualityStatus::AxTruncated);
        assert!(q.truncated);
        assert!(q.has_unreadable);
    }

    #[test]
    fn bounds_intersect_checks_overlap_strictly() {
        let win = WindowBounds {
            x: 100.0,
            y: 100.0,
            width: 400.0,
            height: 300.0,
        };
        let inside = WindowBounds {
            x: 150.0,
            y: 150.0,
            width: 50.0,
            height: 50.0,
        };
        let touching_outside = WindowBounds {
            x: 500.0,
            y: 100.0,
            width: 50.0,
            height: 50.0,
        };
        assert!(bounds_intersect(&inside, &win));
        assert!(!bounds_intersect(&touching_outside, &win));
    }
}
