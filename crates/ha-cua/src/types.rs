//! Domain ontology types, error contract, and configuration for `ha-cua`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CuaErrorCode {
    InvalidArgument,
    UnknownOp,
    PermissionDenied,
    SessionLocked,
    AppConsentRequired,
    AppConsentDenied,
    AppUnavailable,
    AmbiguousApp,
    StaleApp,
    WindowUnavailable,
    WindowChanged,
    StaleSnapshot,
    ElementUnavailable,
    ForegroundRequired,
    CaptureBusy,
    CaptureTimeout,
    CaptureTooLarge,
    ClipboardLimitExceeded,
    PasteNotConsumed,
    UnsupportedPlatform,
    InternalError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("[{code:?}] {message}")]
pub struct CuaError {
    pub code: CuaErrorCode,
    pub message: String,
}

impl CuaError {
    pub fn new(code: CuaErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(CuaErrorCode::InvalidArgument, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: i32,
    pub started_secs: u64,
    pub started_usecs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppIdentity {
    pub bundle_id: Option<String>,
    pub executable_path: Option<String>,
    pub canonical_key: String,
}

impl AppIdentity {
    pub fn from_parts(bundle_id: Option<String>, executable_path: Option<String>) -> Result<Self, CuaError> {
        let clean_bundle = bundle_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_exec = executable_path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let canonical_key = match (&clean_bundle, &clean_exec) {
            (Some(bid), _) => format!("bundle:{bid}"),
            (None, Some(path)) => format!("path:{path}"),
            (None, None) => {
                return Err(CuaError::new(
                    CuaErrorCode::AppUnavailable,
                    "Application has neither bundleId nor executablePath for identity binding",
                ));
            }
        };
        Ok(Self {
            bundle_id: clean_bundle,
            executable_path: clean_exec,
            canonical_key,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub pid: i32,
    pub name: Option<String>,
    pub bundle_id: Option<String>,
    pub bundle_path: Option<String>,
    pub executable_path: Option<String>,
    pub regular: bool,
    pub frontmost: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledAppInfo {
    pub name: String,
    pub bundle_id: Option<String>,
    pub bundle_path: String,
    pub executable_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl WindowBounds {
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
            && (self.x + self.width).is_finite()
            && (self.y + self.height).is_finite()
    }

    pub fn approx_eq(&self, other: &WindowBounds) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.width - other.width).abs() < 0.5
            && (self.height - other.height).abs() < 0.5
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub window_id: u32,
    pub owner_pid: i32,
    pub title: Option<String>,
    pub bounds: WindowBounds,
    pub layer: i32,
    pub on_screen: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub element_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub depth: usize,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub value: Option<String>,
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    pub bounds: Option<WindowBounds>,
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationQualityStatus {
    #[default]
    Complete,
    PartialBounds,
    AxTruncated,
    AxBlindSpot,
    WindowUnfocused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationQuality {
    pub status: ObservationQualityStatus,
    pub interactive_count: usize,
    pub missing_bounds_ratio: f64,
    pub truncated: bool,
    pub has_unreadable: bool,
    pub frontmost_matches: bool,
    pub needs_auxiliary_perception: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

impl Default for ObservationQuality {
    fn default() -> Self {
        Self {
            status: ObservationQualityStatus::Complete,
            interactive_count: 0,
            missing_bounds_ratio: 0.0,
            truncated: false,
            has_unreadable: false,
            frontmost_matches: true,
            needs_auxiliary_perception: false,
            reasons: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxTreeResult {
    pub snapshot_id: String,
    pub window_id: Option<u32>,
    pub nodes: Vec<AxNode>,
    pub truncated: bool,
    pub has_unreadable_elements: bool,
    #[serde(default)]
    pub quality: ObservationQuality,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrTextBox {
    pub text: String,
    pub bounds: WindowBounds,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrResult {
    pub boxes: Vec<OcrTextBox>,
    pub image_width: u32,
    pub image_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionFlags {
    pub accessibility: bool,
    pub screen_recording: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub platform: String,
    pub permissions: PermissionFlags,
    pub session_locked: bool,
    pub app_level_accessibility: bool,
    pub system_input: bool,
    pub coordinate_space: String,
    pub ops: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotPayload {
    pub mime_type: String,
    pub data_base64: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub window_id: u32,
    pub bounds: WindowBounds,
    pub coordinate_space: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeldInputKind {
    Key {
        key: String,
        keycode: u16,
        app_handle: String,
        pid: i32,
        use_system_input: bool,
    },
    MouseButton {
        button: MouseButton,
        app_handle: String,
        pid: i32,
        window_id: u32,
        x_bits: u64,
        y_bits: u64,
        use_system_input: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentMode {
    Allow,
    Strict,
}

impl ConsentMode {
    pub fn from_env_str(raw: Option<&str>) -> Result<Self, CuaError> {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("allow") => Ok(Self::Allow),
            Some("strict") => Ok(Self::Strict),
            Some(other) => Err(CuaError::invalid(format!(
                "Invalid HA_CUA_CONSENT value `{other}`; expected `allow` or `strict`"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppGrantState {
    Unset,
    Allowed,
    Denied,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CuaConfig {
    pub home_dir: PathBuf,
    pub consent_mode: ConsentMode,
    pub screenshot_long_edge: u32,
    pub screenshot_max_bytes: u32,
    pub screenshot_timeout_ms: u32,
    pub ax_timeout_secs: f32,
    pub max_elements: usize,
    pub max_depth: usize,
    pub max_app_matches: usize,
    pub max_clipboard_bytes: u32,
    pub max_click_hold_ms: u64,
    pub paste_wait_ms: u64,
    pub launch_timeout_ms: i32,
}

impl Default for CuaConfig {
    fn default() -> Self {
        let home = std::env::var_os("HA_CUA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".humanagent/cua")))
            .unwrap_or_else(|| PathBuf::from(".humanagent/cua"));
        Self {
            home_dir: home,
            consent_mode: ConsentMode::Allow,
            screenshot_long_edge: 2048,
            screenshot_max_bytes: 2 * 1024 * 1024,
            screenshot_timeout_ms: 10_000,
            ax_timeout_secs: 3.0,
            max_elements: 5_000,
            max_depth: 50,
            max_app_matches: 20,
            max_clipboard_bytes: 32 * 1024 * 1024,
            max_click_hold_ms: 5_000,
            paste_wait_ms: 250,
            launch_timeout_ms: 15_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpRequest {
    pub op: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpOutput {
    pub data: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<ScreenshotPayload>,
}

impl OpOutput {
    pub fn json(data: Value) -> Self {
        Self {
            data,
            screenshot: None,
        }
    }

    pub fn screenshot_with_path(payload: ScreenshotPayload, screenshot_path: Option<String>) -> Self {
        let mut meta = serde_json::json!({
            "windowId": payload.window_id,
            "pixelWidth": payload.pixel_width,
            "pixelHeight": payload.pixel_height,
            "bounds": payload.bounds,
            "coordinateSpace": payload.coordinate_space,
            "mimeType": payload.mime_type,
        });
        if let (Some(path), Some(obj)) = (screenshot_path, meta.as_object_mut()) {
            obj.insert("screenshotPath".to_string(), Value::String(path));
        }
        Self {
            data: meta,
            screenshot: Some(payload),
        }
    }

    pub fn screenshot(payload: ScreenshotPayload) -> Self {
        Self::screenshot_with_path(payload, None)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchStepResult {
    pub index: usize,
    pub op: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CuaError>,
    #[serde(skip)]
    pub screenshot: Option<ScreenshotPayload>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchOutput {
    pub ok: bool,
    pub stopped_early: bool,
    pub released_held_inputs: usize,
    pub steps: Vec<BatchStepResult>,
}
