//! Platform abstraction for native desktop observation and input.

use crate::types::{
    AppInfo, AxTreeResult, CuaConfig, CuaError, InstalledAppInfo, MouseButton, OcrResult,
    PermissionFlags, ProcessIdentity, ScreenshotPayload, WindowBounds, WindowInfo,
};
#[cfg(not(target_os = "macos"))]
use crate::types::CuaErrorCode;
use serde_json::Value;

#[cfg(target_os = "macos")]
pub mod macos;

#[derive(Debug, Clone)]
pub struct AxQueryOptions {
    pub window_id: Option<u32>,
    pub max_elements: usize,
    pub max_depth: usize,
    pub include_menus: bool,
    pub details: bool,
}

#[derive(Debug, Clone)]
pub struct ClickOptions {
    pub x: f64,
    pub y: f64,
    pub button: MouseButton,
    pub click_count: u32,
    pub modifiers_mask: u64,
    pub hold_ms: u64,
    pub use_system_input: bool,
}

#[derive(Debug, Clone)]
pub struct DragOptions {
    pub from_x: f64,
    pub from_y: f64,
    pub to_x: f64,
    pub to_y: f64,
    pub button: MouseButton,
    pub duration_ms: u64,
    pub steps: usize,
    pub modifiers_mask: u64,
    pub use_system_input: bool,
}

#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub window_id: u32,
    pub expected_bounds: WindowBounds,
    pub long_edge: u32,
    pub max_bytes: u32,
    pub timeout_ms: u32,
}

pub trait PlatformBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn permission_flags(&self) -> PermissionFlags;
    fn session_locked(&self) -> bool;
    fn frontmost_pid(&self) -> Option<i32>;

    fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError>;
    fn find_installed_apps(&self, query: &str, max_matches: usize) -> Result<Vec<InstalledAppInfo>, CuaError>;
    fn process_identity(&self, pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError>;
    fn activate_app(&self, pid: i32) -> Result<(), CuaError>;
    fn unhide_app(&self, pid: i32) -> Result<(), CuaError>;
    fn launch_app(&self, app_path: &str, activate: bool, timeout_ms: i32) -> Result<i32, CuaError>;

    fn list_windows(&self, pid: i32, on_screen_only: bool) -> Result<Vec<WindowInfo>, CuaError>;
    fn owned_window(&self, pid: i32, window_id: u32) -> Result<WindowInfo, CuaError>;
    fn show_window(&self, pid: i32, window_id: Option<u32>) -> Result<Option<u32>, CuaError>;

    fn ax_tree(
        &self,
        app_handle: &str,
        pid: i32,
        opts: &AxQueryOptions,
        cfg: &CuaConfig,
    ) -> Result<AxTreeResult, CuaError>;
    fn clear_ax_snapshot(&self, app_handle: &str);
    fn ax_element_bounds(&self, app_handle: &str, element_id: &str) -> Result<Option<WindowBounds>, CuaError>;
    fn ax_enclosing_window_bounds(
        &self,
        app_handle: &str,
        pid: i32,
        element_id: &str,
    ) -> Result<(Option<u32>, Option<WindowBounds>), CuaError>;
    fn ax_window_bounds(&self, pid: i32, window_id: u32, cfg: &CuaConfig) -> Result<Option<WindowBounds>, CuaError>;
    fn ax_list_actions(&self, app_handle: &str, element_id: &str) -> Result<Vec<String>, CuaError>;
    fn ax_perform_action(&self, app_handle: &str, element_id: &str, action: &str) -> Result<(), CuaError>;
    fn ax_invoke_default(&self, app_handle: &str, element_id: &str) -> Result<String, CuaError>;
    fn ax_set_value(&self, app_handle: &str, element_id: &str, value: &Value) -> Result<(), CuaError>;
    fn ax_select_text(
        &self,
        app_handle: &str,
        element_id: &str,
        text: Option<&str>,
        start: Option<usize>,
        length: Option<usize>,
    ) -> Result<(), CuaError>;

    fn mouse_move(&self, pid: i32, x: f64, y: f64, use_system_input: bool) -> Result<(), CuaError>;
    fn mouse_click(&self, pid: i32, opts: &ClickOptions) -> Result<(), CuaError>;
    fn mouse_button_event(
        &self,
        pid: i32,
        button: MouseButton,
        x: f64,
        y: f64,
        down: bool,
        use_system_input: bool,
    ) -> Result<(), CuaError>;
    fn mouse_scroll(
        &self,
        pid: i32,
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
        use_system_input: bool,
    ) -> Result<(), CuaError>;
    fn mouse_drag(&self, pid: i32, opts: &DragOptions) -> Result<(), CuaError>;

    fn type_text(&self, pid: i32, text: &str, use_system_input: bool) -> Result<(), CuaError>;
    fn key_event(
        &self,
        pid: i32,
        keycode: u16,
        modifiers_mask: u64,
        down: bool,
        use_system_input: bool,
    ) -> Result<(), CuaError>;
    fn paste_text(&self, pid: i32, text: &str, cfg: &CuaConfig) -> Result<(), CuaError>;

    fn capture_window_png(&self, pid: i32, opts: &CaptureOptions) -> Result<ScreenshotPayload, CuaError>;
    fn ocr_png(&self, png_bytes: &[u8], window_bounds: WindowBounds) -> Result<OcrResult, CuaError>;
}

#[cfg(not(target_os = "macos"))]
pub struct UnsupportedBackend;

#[cfg(not(target_os = "macos"))]
fn unsupported() -> CuaError {
    CuaError::new(
        CuaErrorCode::UnsupportedPlatform,
        "Native CUA backend is currently implemented for macOS only",
    )
}

#[cfg(not(target_os = "macos"))]
impl PlatformBackend for UnsupportedBackend {
    fn platform_name(&self) -> &'static str {
        std::env::consts::OS
    }
    fn permission_flags(&self) -> PermissionFlags {
        PermissionFlags {
            accessibility: false,
            screen_recording: false,
        }
    }
    fn session_locked(&self) -> bool {
        false
    }
    fn frontmost_pid(&self) -> Option<i32> {
        None
    }
    fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError> {
        Err(unsupported())
    }
    fn find_installed_apps(&self, _q: &str, _m: usize) -> Result<Vec<InstalledAppInfo>, CuaError> {
        Err(unsupported())
    }
    fn process_identity(&self, _pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError> {
        Err(unsupported())
    }
    fn activate_app(&self, _pid: i32) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn unhide_app(&self, _pid: i32) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn launch_app(&self, _p: &str, _a: bool, _t: i32) -> Result<i32, CuaError> {
        Err(unsupported())
    }
    fn list_windows(&self, _pid: i32, _o: bool) -> Result<Vec<WindowInfo>, CuaError> {
        Err(unsupported())
    }
    fn owned_window(&self, _pid: i32, _wid: u32) -> Result<WindowInfo, CuaError> {
        Err(unsupported())
    }
    fn show_window(&self, _pid: i32, _wid: Option<u32>) -> Result<Option<u32>, CuaError> {
        Err(unsupported())
    }
    fn ax_tree(&self, _h: &str, _pid: i32, _o: &AxQueryOptions, _c: &CuaConfig) -> Result<AxTreeResult, CuaError> {
        Err(unsupported())
    }
    fn clear_ax_snapshot(&self, _h: &str) {}
    fn ax_element_bounds(&self, _h: &str, _e: &str) -> Result<Option<WindowBounds>, CuaError> {
        Err(unsupported())
    }
    fn ax_enclosing_window_bounds(&self, _h: &str, _p: i32, _e: &str) -> Result<(Option<u32>, Option<WindowBounds>), CuaError> {
        Err(unsupported())
    }
    fn ax_window_bounds(&self, _p: i32, _w: u32, _c: &CuaConfig) -> Result<Option<WindowBounds>, CuaError> {
        Err(unsupported())
    }
    fn ax_list_actions(&self, _h: &str, _e: &str) -> Result<Vec<String>, CuaError> {
        Err(unsupported())
    }
    fn ax_perform_action(&self, _h: &str, _e: &str, _a: &str) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn ax_invoke_default(&self, _h: &str, _e: &str) -> Result<String, CuaError> {
        Err(unsupported())
    }
    fn ax_set_value(&self, _h: &str, _e: &str, _v: &Value) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn ax_select_text(&self, _h: &str, _e: &str, _t: Option<&str>, _s: Option<usize>, _l: Option<usize>) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn mouse_move(&self, _p: i32, _x: f64, _y: f64, _s: bool) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn mouse_click(&self, _p: i32, _o: &ClickOptions) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn mouse_button_event(&self, _p: i32, _b: MouseButton, _x: f64, _y: f64, _d: bool, _s: bool) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn mouse_scroll(&self, _p: i32, _x: f64, _y: f64, _dx: i32, _dy: i32, _s: bool) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn mouse_drag(&self, _p: i32, _o: &DragOptions) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn type_text(&self, _p: i32, _t: &str, _s: bool) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn key_event(&self, _p: i32, _k: u16, _m: u64, _d: bool, _s: bool) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn paste_text(&self, _p: i32, _t: &str, _c: &CuaConfig) -> Result<(), CuaError> {
        Err(unsupported())
    }
    fn capture_window_png(&self, _p: i32, _o: &CaptureOptions) -> Result<ScreenshotPayload, CuaError> {
        Err(unsupported())
    }
    fn ocr_png(&self, _png_bytes: &[u8], _window_bounds: WindowBounds) -> Result<OcrResult, CuaError> {
        Err(unsupported())
    }
}

#[cfg(target_os = "macos")]
pub fn default_backend() -> macos::MacosBackend {
    macos::MacosBackend::new()
}

#[cfg(not(target_os = "macos"))]
pub fn default_backend() -> UnsupportedBackend {
    UnsupportedBackend
}
