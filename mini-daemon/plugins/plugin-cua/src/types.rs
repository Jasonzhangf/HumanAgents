//! Pure domain types for native `plugin-cua`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CuaRiskTier {
    ReadOnly,
    Low,
    Medium,
    High,
    Critical,
}

pub fn lookup_label<T: Copy>(table: &[(&str, T)], raw: Option<&str>, fallback: T) -> T {
    let Some(token) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    table
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(token))
        .map(|(_, val)| *val)
        .unwrap_or(fallback)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppGrantState {
    Unset,
    Allowed,
    Denied,
}

pub const APP_GRANT_LABELS: &[(&str, AppGrantState)] = &[
    ("allowed", AppGrantState::Allowed),
    ("allow", AppGrantState::Allowed),
    ("granted", AppGrantState::Allowed),
    ("denied", AppGrantState::Denied),
    ("deny", AppGrantState::Denied),
    ("blocked", AppGrantState::Denied),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantDecision {
    Allowed,
    Denied,
    RequiresApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Center,
}

pub const MOUSE_BUTTON_LABELS: &[(&str, MouseButton)] = &[
    ("right", MouseButton::Right),
    ("middle", MouseButton::Center),
    ("center", MouseButton::Center),
];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2D {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplayBounds {
    pub display_id: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl DisplayBounds {
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub window_id: u64,
    pub pid: i32,
    pub owner_name: String,
    pub title: String,
    pub layer: i64,
    pub bounds: DisplayBounds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub role: String,
    pub title: Option<String>,
    pub children: Vec<AxNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotResult {
    pub format: String,
    pub width: f64,
    pub height: f64,
    pub byte_len: usize,
    pub base64_png: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCombo {
    pub key: String,
    pub keycode: u16,
    pub modifiers: Vec<String>,
    pub modifier_flags: u64,
}
