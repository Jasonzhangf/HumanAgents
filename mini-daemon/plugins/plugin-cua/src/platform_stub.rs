//! Non-macOS fallback stub for `plugin-cua`.

use crate::types::{AxNode, DisplayBounds, KeyCombo, MouseButton, Point2D, ScreenshotResult, WindowInfo};

pub fn platform_name() -> &'static str {
    std::env::consts::OS
}

pub fn is_accessibility_trusted() -> bool {
    false
}

pub fn main_display_bounds() -> Result<DisplayBounds, String> {
    Err("native display bounds are only implemented on macOS".to_string())
}

pub fn capture_screenshot() -> Result<ScreenshotResult, String> {
    Err("native screenshot capture is only implemented on macOS".to_string())
}

pub fn post_move(_point: Point2D) -> Result<(), String> {
    Err("native mouse move is only implemented on macOS".to_string())
}

pub fn post_click(_point: Point2D, _button: MouseButton, _clicks: u32) -> Result<(), String> {
    Err("native mouse click is only implemented on macOS".to_string())
}

pub fn post_scroll(_dx: i32, _dy: i32) -> Result<(), String> {
    Err("native scroll is only implemented on macOS".to_string())
}

pub fn post_type_text(_text: &str) -> Result<(), String> {
    Err("native text typing is only implemented on macOS".to_string())
}

pub fn post_hotkey(_combo: &KeyCombo) -> Result<(), String> {
    Err("native hotkey dispatch is only implemented on macOS".to_string())
}

pub fn list_windows(_limit: usize) -> Result<Vec<WindowInfo>, String> {
    Err("native window listing is only implemented on macOS".to_string())
}

pub fn read_ax_tree(_max_depth: usize, _max_nodes: usize) -> Result<AxNode, String> {
    Err("native AX tree inspection is only implemented on macOS".to_string())
}
