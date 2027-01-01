//! Pure-Rust macOS CoreGraphics + ApplicationServices C FFI backend (zero ObjC `.m`).
//!
//! NEVER invokes `AXIsProcessTrustedWithOptions` with prompt=true so no TCC popups are triggered.

use crate::types::{AxNode, DisplayBounds, KeyCombo, MouseButton, Point2D, ScreenshotResult, WindowInfo};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
use core_foundation_sys::base::{CFGetTypeID, CFRelease, CFTypeRef};
use core_foundation_sys::dictionary::{CFDictionaryGetValue, CFDictionaryRef};
use core_foundation_sys::number::{CFNumberGetTypeID, CFNumberGetValue, CFNumberRef, kCFNumberFloat64Type, kCFNumberSInt32Type, kCFNumberSInt64Type};
use core_foundation_sys::string::{CFStringCreateWithCString, CFStringGetCString, CFStringGetLength, CFStringGetMaximumSizeForEncoding, CFStringGetTypeID, CFStringRef, kCFStringEncodingUTF8};
use std::ffi::{CStr, CString};
use std::os::raw::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SHOT_SEQ: AtomicU64 = AtomicU64::new(1);

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 16;
const K_CG_NULL_WINDOW_ID: u32 = 0;
const K_AX_ERROR_SUCCESS: i32 = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *mut c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut c_void,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGEventCreateMouseEvent(
        source: *mut c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *mut c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *mut c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(
        event: *mut c_void,
        string_length: libc::size_t,
        unicode_string: *const u16,
    );
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
}

struct CfOwned(CFTypeRef);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = std::fs::remove_file(&self.0) {
                eprintln!("[plugin-cua] cleanup screenshot {} failed: {err}", self.0.display());
            }
        }
    }
}

pub fn platform_name() -> &'static str {
    "macos"
}

pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn main_display_bounds() -> Result<DisplayBounds, String> {
    let display_id = unsafe { CGMainDisplayID() };
    let rect = unsafe { CGDisplayBounds(display_id) };
    let bounds = DisplayBounds {
        display_id,
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    };
    if !bounds.is_valid() {
        return Err("CGDisplayBounds returned invalid dimensions".to_string());
    }
    Ok(bounds)
}

pub fn capture_screenshot() -> Result<ScreenshotResult, String> {
    let bounds = main_display_bounds()?;
    let tmp_dir = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("create screenshot temp dir failed: {e}"))?;
    let seq = SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = tmp_dir.join(format!("cua-shot-{}-{seq}.png", std::process::id()));
    let _guard = TempFileGuard(path.clone());

    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png"])
        .arg(&path)
        .status()
        .map_err(|e| format!("failed to run screencapture: {e}"))?;
    if !status.success() {
        return Err(format!("screencapture exited with {status} (check Screen Recording permission)"));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| format!("failed to read captured PNG: {e}"))?;
    let base64_png = BASE64_STANDARD.encode(&bytes);
    Ok(ScreenshotResult {
        format: "png".to_string(),
        width: bounds.width,
        height: bounds.height,
        byte_len: bytes.len(),
        base64_png,
        dry_run: false,
    })
}

pub fn post_move(point: Point2D) -> Result<(), String> {
    let pt = CGPoint { x: point.x, y: point.y };
    let ev = unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), K_CG_EVENT_MOUSE_MOVED, pt, 0) };
    if ev.is_null() {
        return Err("CGEventCreateMouseEvent(move) returned null".to_string());
    }
    let _owned = CfOwned(ev as CFTypeRef);
    unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ev) };
    Ok(())
}

pub fn post_click(point: Point2D, button: MouseButton, clicks: u32) -> Result<(), String> {
    let (down_type, up_type, btn_code) = match button {
        MouseButton::Left => (K_CG_EVENT_LEFT_MOUSE_DOWN, K_CG_EVENT_LEFT_MOUSE_UP, 0),
        MouseButton::Right => (K_CG_EVENT_RIGHT_MOUSE_DOWN, K_CG_EVENT_RIGHT_MOUSE_UP, 1),
        MouseButton::Center => (K_CG_EVENT_OTHER_MOUSE_DOWN, K_CG_EVENT_OTHER_MOUSE_UP, 2),
    };
    let pt = CGPoint { x: point.x, y: point.y };
    for _ in 0..clicks.clamp(1, 3) {
        let down = unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), down_type, pt, btn_code) };
        let up = unsafe { CGEventCreateMouseEvent(std::ptr::null_mut(), up_type, pt, btn_code) };
        if down.is_null() || up.is_null() {
            if !down.is_null() {
                unsafe { CFRelease(down as CFTypeRef) };
            }
            if !up.is_null() {
                unsafe { CFRelease(up as CFTypeRef) };
            }
            return Err("CGEventCreateMouseEvent(click) returned null".to_string());
        }
        let _d = CfOwned(down as CFTypeRef);
        let _u = CfOwned(up as CFTypeRef);
        unsafe {
            CGEventPost(K_CG_HID_EVENT_TAP, down);
            CGEventPost(K_CG_HID_EVENT_TAP, up);
        }
    }
    Ok(())
}

pub fn post_scroll(dx: i32, dy: i32) -> Result<(), String> {
    let ev = unsafe {
        CGEventCreateScrollWheelEvent2(std::ptr::null_mut(), K_CG_SCROLL_EVENT_UNIT_LINE, 2, dy, dx, 0)
    };
    if ev.is_null() {
        return Err("CGEventCreateScrollWheelEvent2 returned null".to_string());
    }
    let _owned = CfOwned(ev as CFTypeRef);
    unsafe { CGEventPost(K_CG_HID_EVENT_TAP, ev) };
    Ok(())
}

pub fn post_type_text(text: &str) -> Result<(), String> {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    if utf16.is_empty() {
        return Ok(());
    }
    let down = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 0, true) };
    let up = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), 0, false) };
    if down.is_null() || up.is_null() {
        if !down.is_null() {
            unsafe { CFRelease(down as CFTypeRef) };
        }
        if !up.is_null() {
            unsafe { CFRelease(up as CFTypeRef) };
        }
        return Err("CGEventCreateKeyboardEvent(type_text) returned null".to_string());
    }
    let _d = CfOwned(down as CFTypeRef);
    let _u = CfOwned(up as CFTypeRef);
    unsafe {
        CGEventKeyboardSetUnicodeString(down, utf16.len(), utf16.as_ptr());
        CGEventKeyboardSetUnicodeString(up, utf16.len(), utf16.as_ptr());
        CGEventPost(K_CG_HID_EVENT_TAP, down);
        CGEventPost(K_CG_HID_EVENT_TAP, up);
    }
    Ok(())
}

pub fn post_hotkey(combo: &KeyCombo) -> Result<(), String> {
    let down = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), combo.keycode, true) };
    let up = unsafe { CGEventCreateKeyboardEvent(std::ptr::null_mut(), combo.keycode, false) };
    if down.is_null() || up.is_null() {
        if !down.is_null() {
            unsafe { CFRelease(down as CFTypeRef) };
        }
        if !up.is_null() {
            unsafe { CFRelease(up as CFTypeRef) };
        }
        return Err("CGEventCreateKeyboardEvent(hotkey) returned null".to_string());
    }
    let _d = CfOwned(down as CFTypeRef);
    let _u = CfOwned(up as CFTypeRef);
    unsafe {
        CGEventSetFlags(down, combo.modifier_flags);
        CGEventSetFlags(up, combo.modifier_flags);
        CGEventPost(K_CG_HID_EVENT_TAP, down);
        CGEventPost(K_CG_HID_EVENT_TAP, up);
    }
    Ok(())
}

pub fn list_windows(limit: usize) -> Result<Vec<WindowInfo>, String> {
    let opts = K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
    let arr = unsafe { CGWindowListCopyWindowInfo(opts, K_CG_NULL_WINDOW_ID) };
    if arr.is_null() {
        return Err("CGWindowListCopyWindowInfo returned null".to_string());
    }
    let _owned = CfOwned(arr as CFTypeRef);
    let count = unsafe { CFArrayGetCount(arr) }.max(0) as usize;
    let cap = limit.clamp(1, 200);
    let mut out = Vec::with_capacity(count.min(cap));
    for i in 0..count.min(cap) {
        let entry = unsafe { CFArrayGetValueAtIndex(arr, i as isize) } as CFDictionaryRef;
        if entry.is_null() {
            continue;
        }
        let window_id = dict_i64(entry, "kCGWindowNumber").unwrap_or(0).max(0) as u64;
        let pid = dict_i32(entry, "kCGWindowOwnerPID").unwrap_or(0);
        let owner_name = dict_string(entry, "kCGWindowOwnerName").unwrap_or_default();
        let title = dict_string(entry, "kCGWindowName").unwrap_or_default();
        let layer = dict_i64(entry, "kCGWindowLayer").unwrap_or(0);
        let bounds = dict_bounds(entry).unwrap_or(DisplayBounds {
            display_id: 0,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        });
        out.push(WindowInfo { window_id, pid, owner_name, title, layer, bounds });
    }
    Ok(out)
}

pub fn read_ax_tree(max_depth: usize, max_nodes: usize) -> Result<AxNode, String> {
    if !is_accessibility_trusted() {
        return Err("Accessibility permission not granted (AXIsProcessTrusted=false)".to_string());
    }
    let sys = unsafe { AXUIElementCreateSystemWide() };
    if sys.is_null() {
        return Err("AXUIElementCreateSystemWide returned null".to_string());
    }
    let _owned = CfOwned(sys as CFTypeRef);
    let mut budget = max_nodes.clamp(1, 64);
    Ok(walk_ax_node(sys, max_depth.clamp(1, 4), &mut budget))
}

fn walk_ax_node(elem: *mut c_void, depth_left: usize, budget: &mut usize) -> AxNode {
    *budget = budget.saturating_sub(1);
    let role = ax_attr_string(elem, "AXRole").unwrap_or_else(|| "AXUnknown".to_string());
    let title = ax_attr_string(elem, "AXTitle");
    let mut children = Vec::new();
    if depth_left > 0 && *budget > 0 {
        if let Some(arr_ref) = ax_attr_copy(elem, "AXChildren") {
            let _owned = CfOwned(arr_ref);
            let arr = arr_ref as CFArrayRef;
            let count = unsafe { CFArrayGetCount(arr) }.max(0) as usize;
            for i in 0..count {
                if *budget == 0 {
                    break;
                }
                let child = unsafe { CFArrayGetValueAtIndex(arr, i as isize) } as *mut c_void;
                if !child.is_null() {
                    children.push(walk_ax_node(child, depth_left - 1, budget));
                }
            }
        }
    }
    AxNode { role, title, children }
}

fn ax_attr_copy(elem: *mut c_void, attr_name: &str) -> Option<CFTypeRef> {
    let key = make_cf_string(attr_name)?;
    let _key_owned = CfOwned(key as CFTypeRef);
    let mut value: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(elem, key, &mut value) };
    if err != K_AX_ERROR_SUCCESS || value.is_null() {
        return None;
    }
    Some(value)
}

fn ax_attr_string(elem: *mut c_void, attr_name: &str) -> Option<String> {
    let val = ax_attr_copy(elem, attr_name)?;
    let _owned = CfOwned(val);
    cf_to_string(val)
}

fn make_cf_string(s: &str) -> Option<CFStringRef> {
    let c = CString::new(s).ok()?;
    let cf = unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) };
    (!cf.is_null()).then_some(cf)
}

fn cf_to_string(ptr: CFTypeRef) -> Option<String> {
    if ptr.is_null() || unsafe { CFGetTypeID(ptr) != CFStringGetTypeID() } {
        return None;
    }
    let sref = ptr as CFStringRef;
    let len = unsafe { CFStringGetLength(sref) };
    let cap = unsafe { CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) } + 1;
    let mut buf = vec![0u8; cap.max(1) as usize];
    let ok = unsafe {
        CFStringGetCString(sref, buf.as_mut_ptr() as *mut libc::c_char, cap, kCFStringEncodingUTF8)
    };
    if ok == 0 {
        return None;
    }
    CStr::from_bytes_until_nul(&buf).ok().map(|c| c.to_string_lossy().to_string())
}

fn dict_value(dict: CFDictionaryRef, key: &str) -> Option<CFTypeRef> {
    let cf_key = make_cf_string(key)?;
    let _key_owned = CfOwned(cf_key as CFTypeRef);
    let val = unsafe { CFDictionaryGetValue(dict, cf_key as *const c_void) };
    (!val.is_null()).then_some(val)
}

fn dict_string(dict: CFDictionaryRef, key: &str) -> Option<String> {
    cf_to_string(dict_value(dict, key)?)
}

fn dict_i32(dict: CFDictionaryRef, key: &str) -> Option<i32> {
    let val = dict_value(dict, key)?;
    if unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out: i32 = 0;
    let ok = unsafe { CFNumberGetValue(val as CFNumberRef, kCFNumberSInt32Type, &mut out as *mut i32 as *mut c_void) };
    ok.then_some(out)
}

fn dict_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
    let val = dict_value(dict, key)?;
    if unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out: i64 = 0;
    let ok = unsafe { CFNumberGetValue(val as CFNumberRef, kCFNumberSInt64Type, &mut out as *mut i64 as *mut c_void) };
    ok.then_some(out)
}

fn dict_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
    let val = dict_value(dict, key)?;
    if unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out: f64 = 0.0;
    let ok = unsafe { CFNumberGetValue(val as CFNumberRef, kCFNumberFloat64Type, &mut out as *mut f64 as *mut c_void) };
    ok.then_some(out)
}

fn dict_bounds(dict: CFDictionaryRef) -> Option<DisplayBounds> {
    let b = dict_value(dict, "kCGWindowBounds")? as CFDictionaryRef;
    Some(DisplayBounds {
        display_id: 0,
        x: dict_f64(b, "X")?,
        y: dict_f64(b, "Y")?,
        width: dict_f64(b, "Width")?,
        height: dict_f64(b, "Height")?,
    })
}
