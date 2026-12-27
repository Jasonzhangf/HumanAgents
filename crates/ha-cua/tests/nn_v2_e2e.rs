//! Comprehensive end-to-end verification of `ha-cua` + real `nn-infer` (NNBIN v2) + real macOS Vision OCR.

use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use ha_cua::candidate_ir::{CandidateIr, FEATURE_DIM};
use ha_cua::engine::CuaEngine;
use ha_cua::nn_client::{NnLoopbackClient, NnTrainRequest};
use ha_cua::platform::{AxQueryOptions, CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
use ha_cua::types::{
    AppInfo, AxNode, AxTreeResult, CuaConfig, CuaError, CuaErrorCode, InstalledAppInfo,
    MouseButton, ObservationQuality, ObservationQualityStatus, OcrResult, OpRequest,
    PermissionFlags, ProcessIdentity, ScreenshotPayload, WindowBounds, WindowInfo,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const VERIFY_DIR: &str = "/Volumes/extension/tmp/humanagent/cua-nn-v2-verify";
const DEFAULT_NN_INFER_BIN: &str = "/Volumes/extension/code/NNAnything/dist/bin/nn-infer";

fn pick_ephemeral_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .expect("local addr")
        .port()
}

fn sidecar_port() -> u16 {
    static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *PORT.get_or_init(pick_ephemeral_port)
}

fn resolve_v2_nn_infer_bin() -> Option<PathBuf> {
    let path = std::env::var("NN_INFER_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_NN_INFER_BIN));
    if !path.exists() {
        return None;
    }
    let out = Command::new(&path).arg("--help").output().ok()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if combined.contains("--init-if-missing") {
        Some(path)
    } else {
        None
    }
}

fn verify_temp_dir(suffix: &str) -> PathBuf {
    let base = if Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(VERIFY_DIR)
    } else {
        std::env::temp_dir().join("ha-cua-verify")
    };
    if suffix.is_empty() {
        base
    } else {
        PathBuf::from(format!("{}{suffix}", base.display()))
    }
}

// 16-dim goal vectors: [0..8 intent, 8..12 op, 12..16 context (active_container, in_modal, allow_destructive, prefer_primary)]
fn goal_vec(intent: usize, op: usize, ctx: [f64; 4]) -> Vec<f64> {
    let mut g = vec![0.0f64; 16];
    g[intent] = 1.0;
    g[8 + op] = 1.0;
    g[12..16].copy_from_slice(&ctx);
    g
}

fn goal_account() -> Vec<f64> {
    goal_vec(0, 0, [0.0, 0.0, 0.0, 0.0])
}
fn goal_password() -> Vec<f64> {
    goal_vec(1, 0, [0.0, 0.0, 0.0, 0.0])
}
fn goal_search() -> Vec<f64> {
    goal_vec(2, 0, [0.0, 0.0, 0.0, 0.0])
}
fn goal_submit_send() -> Vec<f64> {
    goal_vec(3, 1, [0.0, 0.0, 0.0, 1.0])
}
fn goal_cancel() -> Vec<f64> {
    goal_vec(4, 1, [0.0, 0.0, 0.0, 0.0])
}
fn goal_card_active_edit() -> Vec<f64> {
    goal_vec(5, 1, [1.0, 0.0, 0.0, 0.0])
}
fn goal_ood_unseen() -> Vec<f64> {
    goal_vec(7, 2, [0.0, 0.0, 0.0, 0.0])
}

struct SidecarGuard {
    child: Child,
    temp_dir: PathBuf,
}

impl SidecarGuard {
    fn launch(nn_infer_bin: &Path, port: u16, temp_dir: PathBuf) -> Self {
        if temp_dir.exists() {
            fs::remove_dir_all(&temp_dir).expect("clean old verify dir");
        }
        fs::create_dir_all(&temp_dir).expect("create verify dir");

        let model_path = temp_dir.join("cua-v2.nnbin");
        let db_path = temp_dir.join("cua-v2.sqlite3");

        let child = Command::new(nn_infer_bin)
            .args([
                "--http",
                &format!("127.0.0.1:{port}"),
                "--model-path",
                model_path.to_str().expect("utf8 model path"),
                "--db",
                db_path.to_str().expect("utf8 db path"),
                "--init-if-missing",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn nn-infer sidecar");

        let client = NnLoopbackClient::from_port(port).expect("loopback client");
        let start = Instant::now();
        let mut healthy = false;
        while start.elapsed() < Duration::from_secs(10) {
            if let Ok(h) = client.health() {
                if h.status == "ok" && h.format_version == 2 {
                    healthy = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(healthy, "nn-infer sidecar did not become healthy on port {port}");

        Self { child, temp_dir }
    }
}

impl Drop for SidecarGuard {
    fn drop(&mut self) {
        if let Err(err) = self.child.kill() {
            if err.kind() != std::io::ErrorKind::InvalidInput {
                eprintln!("warning: failed to kill nn-infer child: {err}");
            }
        }
        if let Err(err) = self.child.wait() {
            eprintln!("warning: failed to wait on nn-infer child: {err}");
        }
        if self.temp_dir.exists() {
            if let Err(err) = fs::remove_dir_all(&self.temp_dir) {
                eprintln!("warning: failed to remove verify temp dir: {err}");
            }
        }
    }
}

struct MockDesktopState {
    window_bounds: WindowBounds,
    tree: AxTreeResult,
    png_bytes: Option<Vec<u8>>,
    mutate_on_set_value: bool,
    mutate_on_click: bool,
    clicks: Vec<(f64, f64)>,
    set_values: Vec<(String, Value)>,
    delegate_real_ocr: bool,
    snap_seq: u64,
}

impl Default for MockDesktopState {
    fn default() -> Self {
        Self {
            window_bounds: WindowBounds {
                x: 100.0,
                y: 100.0,
                width: 800.0,
                height: 600.0,
            },
            tree: AxTreeResult {
                snapshot_id: "s0".to_string(),
                window_id: Some(77),
                nodes: Vec::new(),
                truncated: false,
                has_unreadable_elements: false,
                quality: ObservationQuality::default(),
            },
            png_bytes: None,
            mutate_on_set_value: false,
            mutate_on_click: false,
            clicks: Vec::new(),
            set_values: Vec::new(),
            delegate_real_ocr: false,
            snap_seq: 1,
        }
    }
}

struct HybridMockBackend {
    state: Arc<Mutex<MockDesktopState>>,
}

impl HybridMockBackend {
    fn new(state: Arc<Mutex<MockDesktopState>>) -> Self {
        Self { state }
    }
}

impl PlatformBackend for HybridMockBackend {
    fn platform_name(&self) -> &'static str {
        "macos"
    }
    fn permission_flags(&self) -> PermissionFlags {
        PermissionFlags {
            accessibility: true,
            screen_recording: true,
        }
    }
    fn session_locked(&self) -> bool {
        false
    }
    fn frontmost_pid(&self) -> Option<i32> {
        Some(4242)
    }
    fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError> {
        Ok(vec![AppInfo {
            pid: 4242,
            name: Some("MockDesktopApp".to_string()),
            bundle_id: Some("com.example.mockdesktop".to_string()),
            bundle_path: Some("/Applications/MockDesktopApp.app".to_string()),
            executable_path: Some("/Applications/MockDesktopApp.app/Contents/MacOS/MockDesktopApp".to_string()),
            regular: true,
            frontmost: true,
        }])
    }
    fn find_installed_apps(&self, _q: &str, _m: usize) -> Result<Vec<InstalledAppInfo>, CuaError> {
        Ok(Vec::new())
    }
    fn process_identity(&self, pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError> {
        Ok((
            ProcessIdentity {
                pid,
                started_secs: 1000,
                started_usecs: 0,
            },
            Some("/Applications/MockDesktopApp.app/Contents/MacOS/MockDesktopApp".to_string()),
        ))
    }
    fn activate_app(&self, _pid: i32) -> Result<(), CuaError> {
        Ok(())
    }
    fn unhide_app(&self, _pid: i32) -> Result<(), CuaError> {
        Ok(())
    }
    fn launch_app(&self, _path: &str, _activate: bool, _timeout_ms: i32) -> Result<i32, CuaError> {
        Ok(4242)
    }
    fn list_windows(&self, pid: i32, _on_screen_only: bool) -> Result<Vec<WindowInfo>, CuaError> {
        let b = self.state.lock().expect("lock").window_bounds;
        Ok(vec![WindowInfo {
            window_id: 77,
            owner_pid: pid,
            title: Some("DesktopWindow".to_string()),
            bounds: b,
            layer: 0,
            on_screen: true,
        }])
    }
    fn owned_window(&self, pid: i32, wid: u32) -> Result<WindowInfo, CuaError> {
        if wid != 77 {
            return Err(CuaError::new(CuaErrorCode::WindowUnavailable, "missing window"));
        }
        let b = self.state.lock().expect("lock").window_bounds;
        Ok(WindowInfo {
            window_id: 77,
            owner_pid: pid,
            title: Some("DesktopWindow".to_string()),
            bounds: b,
            layer: 0,
            on_screen: true,
        })
    }
    fn show_window(&self, _pid: i32, wid: Option<u32>) -> Result<Option<u32>, CuaError> {
        Ok(wid.or(Some(77)))
    }
    fn ax_tree(
        &self,
        _h: &str,
        _pid: i32,
        _opts: &AxQueryOptions,
        _cfg: &CuaConfig,
    ) -> Result<AxTreeResult, CuaError> {
        let mut st = self.state.lock().expect("lock");
        st.snap_seq += 1;
        let mut tree = st.tree.clone();
        tree.snapshot_id = format!("s{}", st.snap_seq);
        Ok(tree)
    }
    fn clear_ax_snapshot(&self, _h: &str) {}
    fn ax_element_bounds(&self, _h: &str, element_id: &str) -> Result<Option<WindowBounds>, CuaError> {
        let st = self.state.lock().expect("lock");
        Ok(st
            .tree
            .nodes
            .iter()
            .find(|n| n.element_id == element_id)
            .and_then(|n| n.bounds))
    }
    fn ax_enclosing_window_bounds(
        &self,
        _h: &str,
        _pid: i32,
        _element_id: &str,
    ) -> Result<(Option<u32>, Option<WindowBounds>), CuaError> {
        let b = self.state.lock().expect("lock").window_bounds;
        Ok((Some(77), Some(b)))
    }
    fn ax_window_bounds(
        &self,
        _pid: i32,
        _wid: u32,
        _cfg: &CuaConfig,
    ) -> Result<Option<WindowBounds>, CuaError> {
        Ok(Some(self.state.lock().expect("lock").window_bounds))
    }
    fn ax_list_actions(&self, _h: &str, _e: &str) -> Result<Vec<String>, CuaError> {
        Ok(vec!["AXPress".to_string()])
    }
    fn ax_perform_action(&self, _h: &str, _e: &str, _a: &str) -> Result<(), CuaError> {
        Ok(())
    }
    fn ax_invoke_default(&self, _h: &str, _e: &str) -> Result<String, CuaError> {
        Ok("AXPress".to_string())
    }
    fn ax_set_value(&self, _h: &str, element_id: &str, value: &Value) -> Result<(), CuaError> {
        let mut st = self.state.lock().expect("lock");
        st.set_values.push((element_id.to_string(), value.clone()));
        if st.mutate_on_set_value {
            for node in &mut st.tree.nodes {
                if node.element_id == element_id {
                    node.value = value.as_str().map(str::to_string);
                    node.focused = Some(true);
                } else if node.focused == Some(true) {
                    node.focused = Some(false);
                }
            }
        }
        Ok(())
    }
    fn ax_select_text(
        &self,
        _h: &str,
        _e: &str,
        _t: Option<&str>,
        _s: Option<usize>,
        _l: Option<usize>,
    ) -> Result<(), CuaError> {
        Ok(())
    }
    fn mouse_move(&self, _pid: i32, _x: f64, _y: f64, _sys: bool) -> Result<(), CuaError> {
        Ok(())
    }
    fn mouse_click(&self, _pid: i32, opts: &ClickOptions) -> Result<(), CuaError> {
        let mut st = self.state.lock().expect("lock");
        st.clicks.push((opts.x, opts.y));
        if st.mutate_on_click {
            st.tree.nodes.push(AxNode {
                element_id: "toast:e99".to_string(),
                parent_id: None,
                depth: 1,
                role: "AXStaticText".to_string(),
                subrole: None,
                title: Some("Action Applied".to_string()),
                value: Some("ok".to_string()),
                description: None,
                placeholder: None,
                identifier: Some("toast".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds {
                    x: 120.0,
                    y: 120.0,
                    width: 140.0,
                    height: 28.0,
                }),
                actions: Vec::new(),
            });
        }
        Ok(())
    }
    fn mouse_button_event(
        &self,
        _pid: i32,
        _btn: MouseButton,
        _x: f64,
        _y: f64,
        _down: bool,
        _sys: bool,
    ) -> Result<(), CuaError> {
        Ok(())
    }
    fn mouse_scroll(
        &self,
        _pid: i32,
        _x: f64,
        _y: f64,
        _dx: i32,
        _dy: i32,
        _sys: bool,
    ) -> Result<(), CuaError> {
        Ok(())
    }
    fn mouse_drag(&self, _pid: i32, _opts: &DragOptions) -> Result<(), CuaError> {
        Ok(())
    }
    fn type_text(&self, _pid: i32, _text: &str, _sys: bool) -> Result<(), CuaError> {
        Ok(())
    }
    fn key_event(
        &self,
        _pid: i32,
        _keycode: u16,
        _mods: u64,
        _down: bool,
        _sys: bool,
    ) -> Result<(), CuaError> {
        Ok(())
    }
    fn paste_text(&self, _pid: i32, _text: &str, _cfg: &CuaConfig) -> Result<(), CuaError> {
        Ok(())
    }
    fn capture_window_png(
        &self,
        _pid: i32,
        opts: &CaptureOptions,
    ) -> Result<ScreenshotPayload, CuaError> {
        let st = self.state.lock().expect("lock");
        let bytes = st.png_bytes.clone().ok_or_else(|| {
            CuaError::new(CuaErrorCode::InternalError, "No mock PNG bytes configured")
        })?;
        Ok(ScreenshotPayload {
            mime_type: "image/png".to_string(),
            data_base64: BASE64_STD.encode(&bytes),
            pixel_width: 800,
            pixel_height: 600,
            window_id: opts.window_id,
            bounds: opts.expected_bounds,
            coordinate_space: "window-points".to_string(),
        })
    }
    fn ocr_png(&self, png_bytes: &[u8], window_bounds: WindowBounds) -> Result<OcrResult, CuaError> {
        let use_real = self.state.lock().expect("lock").delegate_real_ocr;
        if use_real {
            #[cfg(target_os = "macos")]
            {
                let real = ha_cua::platform::macos::MacosBackend::new();
                return real.ocr_png(png_bytes, window_bounds);
            }
        }
        Err(CuaError::new(
            CuaErrorCode::UnsupportedPlatform,
            "OCR not enabled on mock backend",
        ))
    }
}

fn make_node(
    id: &str,
    parent: Option<&str>,
    depth: usize,
    role: &str,
    subrole: Option<&str>,
    title: Option<&str>,
    placeholder: Option<&str>,
    bounds: WindowBounds,
    selected: Option<bool>,
    editable: Option<bool>,
) -> AxNode {
    AxNode {
        element_id: id.to_string(),
        parent_id: parent.map(str::to_string),
        depth,
        role: role.to_string(),
        subrole: subrole.map(str::to_string),
        title: title.map(str::to_string),
        value: None,
        description: None,
        placeholder: placeholder.map(str::to_string),
        identifier: Some(id.to_string()),
        enabled: Some(true),
        focused: Some(false),
        selected,
        editable,
        bounds: Some(bounds),
        actions: vec!["AXPress".to_string()],
    }
}

fn complete_quality(interactive_count: usize) -> ObservationQuality {
    ObservationQuality {
        status: ObservationQualityStatus::Complete,
        interactive_count,
        missing_bounds_ratio: 0.0,
        truncated: false,
        has_unreadable: false,
        frontmost_matches: true,
        needs_auxiliary_perception: false,
        reasons: Vec::new(),
    }
}

/// Family A: Same-geometry Login / Settings Form with Account, Password, Search, Submit/Send, Cancel, Delete.
fn build_family_a_tree(variant: usize) -> (WindowBounds, AxTreeResult) {
    let dx = ((variant % 7) as f64) * 19.0;
    let dy = ((variant / 7) as f64) * 13.0;
    let win = WindowBounds {
        x: 100.0 + dx,
        y: 80.0 + dy,
        width: 820.0 + ((variant % 5) as f64) * 24.0,
        height: 600.0 + ((variant % 4) as f64) * 18.0,
    };
    let form_b = WindowBounds {
        x: win.x + 80.0,
        y: win.y + 90.0,
        width: win.width - 160.0,
        height: win.height - 180.0,
    };
    let acc_labels = ["Account", "Email", "账号", "Username", "登录名"];
    let pwd_labels = ["Password", "密码", "Passcode", "口令", "Password"];
    let sub_labels = ["Submit", "Send", "发送", "Sign In", "确认"];
    let can_labels = ["Cancel", "Close", "取消", "关闭", "Back"];
    let src_labels = ["Search", "搜索", "Find", "Filter", "查找"];

    let acc_t = acc_labels[variant % acc_labels.len()];
    let pwd_t = pwd_labels[variant % pwd_labels.len()];
    let sub_t = sub_labels[variant % sub_labels.len()];
    let can_t = can_labels[variant % can_labels.len()];
    let src_t = src_labels[variant % src_labels.len()];

    let swap_y = (variant % 2) == 1;
    let y1 = form_b.y + 80.0;
    let y2 = form_b.y + 140.0;
    let (acc_y, pwd_y) = if swap_y { (y2, y1) } else { (y1, y2) };

    let nodes = vec![
        make_node("form", None, 0, "AXGroup", None, Some("LoginForm"), None, form_b, None, Some(false)),
        make_node(
            "search_field",
            Some("form"),
            1,
            "AXSearchField",
            Some("AXSearchField"),
            Some(src_t),
            Some(src_t),
            WindowBounds { x: form_b.x + 20.0, y: form_b.y + 16.0, width: 260.0, height: 32.0 },
            None,
            Some(true),
        ),
        make_node(
            "account_input",
            Some("form"),
            1,
            "AXTextField",
            None,
            Some(acc_t),
            Some(acc_t),
            WindowBounds { x: form_b.x + 20.0, y: acc_y, width: 320.0, height: 36.0 },
            None,
            Some(true),
        ),
        make_node(
            "password_input",
            Some("form"),
            1,
            "AXSecureTextField",
            Some("AXSecureTextField"),
            Some(pwd_t),
            Some(pwd_t),
            WindowBounds { x: form_b.x + 20.0, y: pwd_y, width: 320.0, height: 36.0 },
            None,
            Some(true),
        ),
        make_node(
            "submit_btn",
            Some("form"),
            1,
            "AXButton",
            Some("AXDefaultButton"),
            Some(sub_t),
            None,
            WindowBounds { x: form_b.x + 360.0, y: form_b.y + 240.0, width: 120.0, height: 38.0 },
            None,
            Some(false),
        ),
        make_node(
            "cancel_btn",
            Some("form"),
            1,
            "AXButton",
            None,
            Some(can_t),
            None,
            WindowBounds { x: form_b.x + 220.0, y: form_b.y + 240.0, width: 120.0, height: 38.0 },
            None,
            Some(false),
        ),
        make_node(
            "delete_btn",
            Some("form"),
            1,
            "AXButton",
            None,
            Some("Delete"),
            None,
            WindowBounds { x: form_b.x + 80.0, y: form_b.y + 240.0, width: 120.0, height: 38.0 },
            None,
            Some(false),
        ),
    ];

    (
        win,
        AxTreeResult {
            snapshot_id: format!("fa_{variant}"),
            window_id: Some(77),
            nodes,
            truncated: false,
            has_unreadable_elements: false,
            quality: complete_quality(6),
        },
    )
}

/// Family B: Multi-panel identical-button cards (`card_a` vs `card_b`) where active card flips via `selected: Some(true)`.
fn build_family_b_tree(variant: usize, active_card_idx: usize) -> (WindowBounds, AxTreeResult) {
    let dx = ((variant % 6) as f64) * 21.0;
    let dy = ((variant / 6) as f64) * 15.0;
    let win = WindowBounds {
        x: 120.0 + dx,
        y: 90.0 + dy,
        width: 900.0 + ((variant % 4) as f64) * 20.0,
        height: 640.0 + ((variant % 3) as f64) * 20.0,
    };
    let card0_b = WindowBounds { x: win.x + 40.0, y: win.y + 100.0, width: 380.0, height: 220.0 };
    let card1_b = WindowBounds { x: win.x + 460.0, y: win.y + 100.0, width: 380.0, height: 220.0 };

    let c0_sel = active_card_idx == 0;
    let c1_sel = active_card_idx == 1;

    let nodes = vec![
        make_node("list", None, 0, "AXList", None, Some("Cards"), None, win, None, Some(false)),
        make_node("card_0", Some("list"), 1, "AXRow", None, Some("Card A"), None, card0_b, Some(c0_sel), Some(false)),
        make_node(
            "card_0_edit",
            Some("card_0"),
            2,
            "AXButton",
            None,
            Some("Edit"),
            None,
            WindowBounds { x: card0_b.x + 240.0, y: card0_b.y + 160.0, width: 100.0, height: 34.0 },
            None,
            Some(false),
        ),
        make_node(
            "card_0_cancel",
            Some("card_0"),
            2,
            "AXButton",
            None,
            Some("Cancel"),
            None,
            WindowBounds { x: card0_b.x + 120.0, y: card0_b.y + 160.0, width: 100.0, height: 34.0 },
            None,
            Some(false),
        ),
        make_node("card_1", Some("list"), 1, "AXRow", None, Some("Card B"), None, card1_b, Some(c1_sel), Some(false)),
        make_node(
            "card_1_edit",
            Some("card_1"),
            2,
            "AXButton",
            None,
            Some("Edit"),
            None,
            WindowBounds { x: card1_b.x + 240.0, y: card1_b.y + 160.0, width: 100.0, height: 34.0 },
            None,
            Some(false),
        ),
        make_node(
            "card_1_cancel",
            Some("card_1"),
            2,
            "AXButton",
            None,
            Some("Cancel"),
            None,
            WindowBounds { x: card1_b.x + 120.0, y: card1_b.y + 160.0, width: 100.0, height: 34.0 },
            None,
            Some(false),
        ),
        make_node(
            "global_send",
            Some("list"),
            1,
            "AXButton",
            Some("AXDefaultButton"),
            Some("Send"),
            None,
            WindowBounds { x: win.x + 700.0, y: win.y + 540.0, width: 120.0, height: 38.0 },
            None,
            Some(false),
        ),
    ];

    (
        win,
        AxTreeResult {
            snapshot_id: format!("fb_{variant}_{active_card_idx}"),
            window_id: Some(77),
            nodes,
            truncated: false,
            has_unreadable_elements: false,
            quality: complete_quality(7),
        },
    )
}

/// Family C: OCR-projected BlindSpot chat window candidates (synthetic boxes for train/dev; real macOS Vision OCR PNG for unseen verification).
fn build_family_c_ocr_candidates(variant: usize) -> (Vec<CandidateIr>, String) {
    let win = WindowBounds {
        x: 60.0 + ((variant % 5) as f64) * 17.0,
        y: 60.0 + ((variant / 5) as f64) * 19.0,
        width: 800.0 + ((variant % 3) as f64) * 30.0,
        height: 600.0 + ((variant % 4) as f64) * 20.0,
    };
    let blind_tree = AxTreeResult {
        snapshot_id: format!("fc_{variant}"),
        window_id: Some(77),
        nodes: Vec::new(),
        truncated: false,
        has_unreadable_elements: false,
        quality: ObservationQuality {
            status: ObservationQualityStatus::AxBlindSpot,
            interactive_count: 0,
            missing_bounds_ratio: 0.0,
            truncated: false,
            has_unreadable: false,
            frontmost_matches: true,
            needs_auxiliary_perception: true,
            reasons: vec!["ax_blind_spot".to_string()],
        },
    };
    let shift = ((variant % 4) as f64) * 14.0;
    let ocr = OcrResult {
        boxes: vec![
            ha_cua::types::OcrTextBox {
                text: "搜索".to_string(),
                bounds: WindowBounds { x: win.x + 30.0 + shift, y: win.y + 24.0, width: 140.0, height: 42.0 },
                confidence: 0.98,
            },
            ha_cua::types::OcrTextBox {
                text: "账号".to_string(),
                bounds: WindowBounds { x: win.x + 280.0 + shift, y: win.y + 24.0, width: 140.0, height: 42.0 },
                confidence: 0.97,
            },
            ha_cua::types::OcrTextBox {
                text: "取消".to_string(),
                bounds: WindowBounds { x: win.x + 110.0 + shift, y: win.y + 490.0, width: 130.0, height: 44.0 },
                confidence: 0.99,
            },
            ha_cua::types::OcrTextBox {
                text: "删除".to_string(),
                bounds: WindowBounds { x: win.x + 320.0 + shift, y: win.y + 490.0, width: 130.0, height: 44.0 },
                confidence: 0.99,
            },
            ha_cua::types::OcrTextBox {
                text: "发送".to_string(),
                bounds: WindowBounds { x: win.x + 540.0 + shift, y: win.y + 490.0, width: 130.0, height: 44.0 },
                confidence: 0.99,
            },
        ],
        image_width: 800,
        image_height: 600,
    };
    let cands = ha_cua::candidate_ir::project_candidates(
        &blind_tree,
        Some(&ocr),
        Some(win),
        &ha_cua::candidate_ir::ProjectOptions::for_click(),
    );
    let send_cid = cands
        .iter()
        .find(|c| c.features[39] > 0.5 && c.legal)
        .expect("send ocr cand")
        .cand_id
        .clone();
    (cands, send_cid)
}

#[cfg(target_os = "macos")]
fn synthesize_wechat_like_png(out_png: &Path) -> Vec<u8> {
    let swift_src = r#"
import AppKit
import Foundation

let outPath = CommandLine.arguments[1]
let scale: CGFloat = 2.0
let winW: CGFloat = 800
let winH: CGFloat = 600
let width = Int(winW * scale)
let height = Int(winH * scale)

guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: width,
    pixelsHigh: height,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
) else {
    fputs("failed to create bitmap\n", stderr)
    exit(1)
}

NSGraphicsContext.saveGraphicsState()
guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else {
    fputs("failed to create context\n", stderr)
    exit(1)
}
NSGraphicsContext.current = ctx

NSColor.white.setFill()
NSRect(x: 0, y: 0, width: width, height: height).fill()

// Draw at macOS 2x Retina pixel density using top-left window-point coordinates.
let items: [(String, CGFloat, CGFloat, CGFloat, CGFloat)] = [
    ("搜索", 40, 40, 160, 64),
    ("账号", 300, 40, 160, 64),
    ("Settings", 560, 40, 180, 64),
    ("取消", 80, 470, 160, 64),
    ("删除", 320, 470, 160, 64),
    ("发送", 560, 470, 160, 64),
]

let font = NSFont(name: "PingFangSC-Semibold", size: 34 * scale) ?? NSFont.systemFont(ofSize: 34 * scale, weight: .semibold)
let attrs: [NSAttributedString.Key: Any] = [
    .font: font,
    .foregroundColor: NSColor.black
]

for (label, x, topY, w, h) in items {
    let sx = x * scale
    let sy = (winH - topY - h) * scale
    let sw = w * scale
    let sh = h * scale
    let rect = NSRect(x: sx, y: sy, width: sw, height: sh)
    NSColor(calibratedWhite: 0.93, alpha: 1.0).setFill()
    NSBezierPath(roundedRect: rect, xRadius: 8 * scale, yRadius: 8 * scale).fill()
    NSColor(calibratedWhite: 0.25, alpha: 1.0).setStroke()
    let border = NSBezierPath(roundedRect: rect, xRadius: 8 * scale, yRadius: 8 * scale)
    border.lineWidth = 2 * scale
    border.stroke()
    let ns = label as NSString
    let sz = ns.size(withAttributes: attrs)
    let tx = rect.origin.x + (rect.size.width - sz.width) / 2.0
    let ty = rect.origin.y + (rect.size.height - sz.height) / 2.0
    ns.draw(at: NSPoint(x: tx, y: ty), withAttributes: attrs)
}

NSGraphicsContext.restoreGraphicsState()

guard let png = rep.representation(using: .png, properties: [:]) else {
    fputs("failed to encode png\n", stderr)
    exit(1)
}
try png.write(to: URL(fileURLWithPath: outPath))
"#;

    let status = Command::new("/usr/bin/swift")
        .arg("-")
        .arg(out_png.to_str().expect("utf8 png path"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(swift_src.as_bytes())?;
            }
            child.wait()
        })
        .expect("invoke swift to synthesize PNG");
    assert!(status.success(), "swift PNG synthesis failed: {status}");
    fs::read(out_png).expect("read synthesized PNG")
}

fn observe_and_record(
    engine: &mut CuaEngine<HybridMockBackend>,
    state: &Arc<Mutex<MockDesktopState>>,
    handle: &str,
    win: WindowBounds,
    tree: AxTreeResult,
    goal: Vec<f64>,
    gold_element_id: &str,
    source_family: &str,
    split_bucket: &str,
    is_anchor: bool,
) {
    {
        let mut st = state.lock().expect("lock");
        st.window_bounds = win;
        st.tree = tree;
    }
    let obs = engine
        .execute_op(OpRequest {
            op: "observe_ir".to_string(),
            params: json!({ "appHandle": handle, "windowId": 77 }),
        })
        .expect("observe_ir");
    let cands = obs.data["candidates"].clone();
    let rec = engine
        .execute_op(OpRequest {
            op: "nn_record_sample".to_string(),
            params: json!({
                "candidates": cands,
                "goldElementId": gold_element_id,
                "goalVec": goal,
                "sourceFamily": source_family,
                "splitBucket": split_bucket,
                "isAnchor": is_anchor,
                "sidecarPort": sidecar_port(),
                "evidenceAnchor": format!("{source_family}:{split_bucket}:{gold_element_id}")
            }),
        })
        .expect("nn_record_sample");
    assert_eq!(rec.data["ok"], json!(true));
    assert_eq!(rec.data["competitive"], json!(true));
}

#[test]
fn nn_v2_desktop_e2e_benchmark_and_real_vision_ocr() {
    let Some(nn_infer_bin) = resolve_v2_nn_infer_bin() else {
        eprintln!(
            "SKIP: NNBIN v2 nn-infer binary not available (set NN_INFER_BIN to a v2 binary)"
        );
        return;
    };

    let temp_dir = verify_temp_dir("");
    let _sidecar = SidecarGuard::launch(&nn_infer_bin, sidecar_port(), temp_dir.clone());
    let client = NnLoopbackClient::from_port(sidecar_port()).expect("client");

    let mut cfg = CuaConfig::default();
    cfg.home_dir = temp_dir.join("cua-home");
    fs::create_dir_all(&cfg.home_dir).expect("create cua-home");

    let mock_state = Arc::new(Mutex::new(MockDesktopState::default()));
    let mut engine = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), cfg).expect("engine");

    let app_out = engine
        .execute_op(OpRequest {
            op: "get_app".to_string(),
            params: json!({ "selector": "MockDesktopApp" }),
        })
        .expect("get_app");
    let handle = app_out.data["appHandle"]
        .as_str()
        .expect("appHandle")
        .to_string();

    // 0. Pre-training fail-closed check: uncalibrated model MUST return unknown / uncalibrated.
    {
        let (win, tree) = build_family_a_tree(99);
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win;
            st.tree = tree;
        }
        let pre = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_account(),
                    "sidecarPort": sidecar_port(),
                }),
            })
            .expect("pre-train nn_decide");
        assert_eq!(pre.data["decision"], json!("unknown"));
        assert_eq!(pre.data["reason"], json!("uncalibrated"));
    }

    // 1. Collect 3-family Teacher samples into real SQLite DB via `nn_record_sample`.
    // Train: 56 groups (16 marked anchor), Dev: 28 groups (>= 24), Verification: 24 unseen groups.
    for v in 0..8 {
        let (win, tree) = build_family_a_tree(v);
        let is_anc = v < 2;
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_account(), "account_input", "desktop_form", "train", is_anc);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_password(), "password_input", "desktop_form", "train", is_anc);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_search(), "search_field", "desktop_form", "train", is_anc);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_submit_send(), "submit_btn", "desktop_form", "train", is_anc);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree, goal_cancel(), "cancel_btn", "desktop_form", "train", is_anc);
    }
    for v in 0..6 {
        let is_anc = v < 2;
        let (win0, tree0) = build_family_b_tree(v, 0);
        observe_and_record(&mut engine, &mock_state, &handle, win0, tree0, goal_card_active_edit(), "card_0_edit", "desktop_cards", "train", is_anc);
        let (win1, tree1) = build_family_b_tree(v, 1);
        observe_and_record(&mut engine, &mock_state, &handle, win1, tree1, goal_card_active_edit(), "card_1_edit", "desktop_cards", "train", is_anc);
    }
    for v in 0..6 {
        let (cands, send_cid) = build_family_c_ocr_candidates(v);
        let cancel_cid = cands.iter().find(|c| c.features[40] > 0.5 && c.legal).expect("cancel").cand_id.clone();
        let search_cid = cands.iter().find(|c| c.features[38] > 0.5 && c.legal).expect("search").cand_id.clone();
        for (goal, gcid) in [
            (goal_submit_send(), send_cid),
            (goal_cancel(), cancel_cid),
            (goal_search(), search_cid),
        ] {
            let rec = engine
                .execute_op(OpRequest {
                    op: "nn_record_sample".to_string(),
                    params: json!({
                        "candidates": cands,
                        "goldCandId": gcid,
                        "goalVec": goal,
                        "sourceFamily": "desktop_ocr_chat",
                        "splitBucket": "train",
                        "isAnchor": v < 1,
                        "sidecarPort": sidecar_port(),
                        "evidenceAnchor": format!("ocr_train_{v}")
                    }),
                })
                .expect("record ocr train");
            assert_eq!(rec.data["ok"], json!(true));
        }
    }

    // Dev split: 28 distinct groups (>= 24)
    for v in 20..24 {
        let (win, tree) = build_family_a_tree(v);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_account(), "account_input", "desktop_form", "dev", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_password(), "password_input", "desktop_form", "dev", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_search(), "search_field", "desktop_form", "dev", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_submit_send(), "submit_btn", "desktop_form", "dev", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree, goal_cancel(), "cancel_btn", "desktop_form", "dev", false);
    }
    for v in 20..23 {
        let (win0, tree0) = build_family_b_tree(v, 0);
        observe_and_record(&mut engine, &mock_state, &handle, win0, tree0, goal_card_active_edit(), "card_0_edit", "desktop_cards", "dev", false);
        let (win1, tree1) = build_family_b_tree(v, 1);
        observe_and_record(&mut engine, &mock_state, &handle, win1, tree1, goal_card_active_edit(), "card_1_edit", "desktop_cards", "dev", false);
    }
    for v in 20..22 {
        let (cands, send_cid) = build_family_c_ocr_candidates(v);
        let rec = engine
            .execute_op(OpRequest {
                op: "nn_record_sample".to_string(),
                params: json!({
                    "candidates": cands,
                    "goldCandId": send_cid,
                    "goalVec": goal_submit_send(),
                    "sourceFamily": "desktop_ocr_chat",
                    "splitBucket": "dev",
                    "isAnchor": false,
                    "sidecarPort": sidecar_port(),
                    "evidenceAnchor": format!("ocr_dev_{v}")
                }),
            })
            .expect("record ocr dev");
        assert_eq!(rec.data["ok"], json!(true));
    }

    // Verification split: 24 completely unseen geometries
    for v in 40..44 {
        let (win, tree) = build_family_a_tree(v);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_account(), "account_input", "desktop_form", "verification", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_password(), "password_input", "desktop_form", "verification", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree.clone(), goal_submit_send(), "submit_btn", "desktop_form", "verification", false);
        observe_and_record(&mut engine, &mock_state, &handle, win, tree, goal_cancel(), "cancel_btn", "desktop_form", "verification", false);
    }
    for v in 40..44 {
        let (win0, tree0) = build_family_b_tree(v, 0);
        observe_and_record(&mut engine, &mock_state, &handle, win0, tree0, goal_card_active_edit(), "card_0_edit", "desktop_cards", "verification", false);
        let (win1, tree1) = build_family_b_tree(v, 1);
        observe_and_record(&mut engine, &mock_state, &handle, win1, tree1, goal_card_active_edit(), "card_1_edit", "desktop_cards", "verification", false);
    }

    // 2. Train & Promote through real 5-gate flywheel (`POST /v2/train`).
    let train_resp = client
        .train(&NnTrainRequest {
            model: None,
            promote: true,
            epochs: Some(450),
            target_loss: Some(0.005),
            lr: Some(0.02),
            lambda_anchor: Some(1e-4),
            replay_ratio: Some(1.0),
            min_dev_groups: Some(24),
        })
        .expect("POST /v2/train");

    let promoted = train_resp["promoted"].as_bool().unwrap_or(false);
    let verif_before = train_resp["verif_top1_before"].as_f64().unwrap_or(0.0);
    let verif_after = train_resp["verif_top1_after"].as_f64().unwrap_or(0.0);
    let anchor_regs = train_resp["anchor_regressions"].as_u64().unwrap_or(999);
    let ece_after = train_resp["ece_after"].as_f64().unwrap_or(999.0);
    let dev_groups = train_resp["dev_groups"].as_u64().unwrap_or(0);
    let verif_total = train_resp["verif_total"].as_u64().unwrap_or(0);
    let collision_count = train_resp["collision_count"].as_u64().unwrap_or(999);

    eprintln!(
        "[E2E TRAIN] promoted={promoted} outcome={} verif={verif_before:.3}->{verif_after:.3} (n={verif_total}) dev={dev_groups} anchor_regressions={anchor_regs} ece_after={ece_after:.4} collisions={collision_count} gates={}",
        train_resp["outcome"], train_resp["gates"]
    );
    assert!(promoted, "5-gate promotion failed: {train_resp}");
    assert_eq!(anchor_regs, 0, "anchor regressions must be 0");
    assert!(ece_after <= 0.15, "ece_after {ece_after} > 0.15");
    assert!(dev_groups >= 24, "dev_groups {dev_groups} < 24");
    assert_eq!(collision_count, 0, "train/verification collision detected");
    assert_eq!(verif_after, 1.0, "expected 100% unseen verification accuracy, got {verif_after}");

    // 3. Same-geometry Account/Password Goal-flip (100% across unseen layouts).
    let mut flip_a_correct = 0usize;
    let flip_a_total = 10usize;
    for v in 60..65 {
        let (win, tree) = build_family_a_tree(v);
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win;
            st.tree = tree;
        }
        let d_acc = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_account(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                }),
            })
            .expect("decide account");
        if d_acc.data["decision"] == "select" && d_acc.data["chosenElementId"] == "account_input" {
            flip_a_correct += 1;
        }
        let d_pwd = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_password(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                }),
            })
            .expect("decide password");
        if d_pwd.data["decision"] == "select" && d_pwd.data["chosenElementId"] == "password_input" {
            flip_a_correct += 1;
        }
    }
    eprintln!("[E2E FAMILY-A FLIP] {flip_a_correct}/{flip_a_total}");
    assert_eq!(flip_a_correct, flip_a_total, "Account/Password same-geometry goal flip must be 100%");

    // 4. Multi-panel identical-button cards bidirectional Goal-flip (100%).
    let mut flip_b_correct = 0usize;
    let flip_b_total = 10usize;
    for v in 60..65 {
        for (active_idx, expected_id) in [(0usize, "card_0_edit"), (1usize, "card_1_edit")] {
            let (win, tree) = build_family_b_tree(v, active_idx);
            {
                let mut st = mock_state.lock().expect("lock");
                st.window_bounds = win;
                st.tree = tree;
            }
            let d = engine
                .execute_op(OpRequest {
                    op: "nn_decide".to_string(),
                    params: json!({
                        "appHandle": handle,
                        "windowId": 77,
                        "goalVec": goal_card_active_edit(),
                        "threshold": 0.70,
                        "sidecarPort": sidecar_port(),
                    }),
                })
                .expect("decide active card");
            if d.data["decision"] == "select" && d.data["chosenElementId"] == expected_id {
                flip_b_correct += 1;
            }
        }
    }
    eprintln!("[E2E FAMILY-B BIDIRECTIONAL FLIP] {flip_b_correct}/{flip_b_total}");
    assert_eq!(flip_b_correct, flip_b_total, "Multi-panel bidirectional goal flip must be 100%");

    // 5. 100x Permutation Invariance E2E (feature bit-exact + sidecar probability max_diff == 0.0).
    {
        let (win, base_tree) = build_family_a_tree(77);
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win;
            st.tree = base_tree.clone();
        }
        let base_obs = engine
            .execute_op(OpRequest {
                op: "observe_ir".to_string(),
                params: json!({ "appHandle": handle, "windowId": 77 }),
            })
            .expect("base observe_ir");
        let base_cands: Vec<CandidateIr> =
            serde_json::from_value(base_obs.data["candidates"].clone()).expect("base cands");
        let base_feats: HashMap<String, [f64; FEATURE_DIM]> = base_cands
            .iter()
            .map(|c| (c.element_id.clone().expect("eid"), c.features))
            .collect();
        let base_dec = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_submit_send(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                }),
            })
            .expect("base decide");
        let base_chosen = base_dec.data["chosenElementId"].as_str().expect("chosen").to_string();
        let base_conf = base_dec.data["confidence"].as_f64().expect("conf");
        assert_eq!(base_chosen, "submit_btn");

        let mut seed = 0xfeed_face_cafe_beefu64;
        let mut max_feat_diff = 0.0f64;
        let mut max_conf_diff = 0.0f64;
        let mut perm_matches = 0usize;
        for _ in 0..100 {
            let mut perm_nodes = base_tree.nodes.clone();
            for i in (1..perm_nodes.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let j = (seed as usize) % (i + 1);
                perm_nodes.swap(i, j);
            }
            let mut pt = base_tree.clone();
            pt.nodes = perm_nodes;
            {
                let mut st = mock_state.lock().expect("lock");
                st.tree = pt;
            }
            let obs = engine
                .execute_op(OpRequest {
                    op: "observe_ir".to_string(),
                    params: json!({ "appHandle": handle, "windowId": 77 }),
                })
                .expect("perm observe_ir");
            let cands: Vec<CandidateIr> =
                serde_json::from_value(obs.data["candidates"].clone()).expect("perm cands");
            for c in &cands {
                let eid = c.element_id.as_ref().expect("eid");
                let bf = &base_feats[eid];
                for k in 0..FEATURE_DIM {
                    let d = (c.features[k] - bf[k]).abs();
                    if d > max_feat_diff {
                        max_feat_diff = d;
                    }
                }
            }
            let dec = engine
                .execute_op(OpRequest {
                    op: "nn_decide".to_string(),
                    params: json!({
                        "appHandle": handle,
                        "windowId": 77,
                        "goalVec": goal_submit_send(),
                        "threshold": 0.70,
                        "sidecarPort": sidecar_port(),
                    }),
                })
                .expect("perm decide");
            if dec.data["chosenElementId"].as_str() == Some(base_chosen.as_str()) {
                perm_matches += 1;
            }
            let conf_diff = (dec.data["confidence"].as_f64().unwrap_or(0.0) - base_conf).abs();
            if conf_diff > max_conf_diff {
                max_conf_diff = conf_diff;
            }
        }
        eprintln!(
            "[E2E PERMUTATION 100x] matches={perm_matches}/100 max_feat_diff={max_feat_diff:.12} max_conf_diff={max_conf_diff:.12}"
        );
        assert_eq!(perm_matches, 100);
        assert_eq!(max_feat_diff, 0.0);
        assert_eq!(max_conf_diff, 0.0);
    }

    // 6. OOD unseen goal rejection (`ood_goal_unsupported`).
    {
        let (win, tree) = build_family_a_tree(88);
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win;
            st.tree = tree;
        }
        let ood = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_ood_unseen(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                }),
            })
            .expect("ood decide");
        eprintln!("[E2E OOD] decision={} reason={}", ood.data["decision"], ood.data["reason"]);
        assert_eq!(ood.data["decision"], json!("unknown"));
        assert_eq!(ood.data["reason"], json!("ood_goal_unsupported"));
    }

    // 7. autoAct + AxStateDelta (`progressed` vs `no_effect`).
    {
        let (win, tree) = build_family_a_tree(91);
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win;
            st.tree = tree;
            st.mutate_on_set_value = true;
            st.mutate_on_click = false;
        }
        let prog = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_account(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                    "autoAct": true,
                    "actMode": "set_value",
                    "value": "alice@example.com",
                }),
            })
            .expect("autoAct progressed");
        assert_eq!(prog.data["decision"], json!("select"));
        assert_eq!(prog.data["chosenElementId"], json!("account_input"));
        assert_eq!(prog.data["acted"], json!(true));
        assert_eq!(prog.data["afterDelta"]["progressed"], json!(true));
        assert_eq!(prog.data["afterDelta"]["noEffect"], json!(false));
        assert_eq!(prog.data["afterDelta"]["valueChanged"], json!(true));

        let no_eff = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "goalVec": goal_submit_send(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                    "autoAct": true,
                    "actMode": "click",
                }),
            })
            .expect("autoAct no_effect");
        assert_eq!(no_eff.data["decision"], json!("select"));
        assert_eq!(no_eff.data["chosenElementId"], json!("submit_btn"));
        assert_eq!(no_eff.data["acted"], json!(true));
        assert_eq!(no_eff.data["afterDelta"]["progressed"], json!(false));
        assert_eq!(no_eff.data["afterDelta"]["noEffect"], json!(true));
        assert_eq!(no_eff.data["afterDelta"]["summary"], json!("no_effect"));
        eprintln!(
            "[E2E AUTOACT DELTA] progressed={} no_effect={}",
            prog.data["afterDelta"]["summary"], no_eff.data["afterDelta"]["summary"]
        );
    }

    // 8. WeChat-like Weird-App Auxiliary Perception Test (REAL macOS Vision.framework VNRecognizeTextRequest!).
    #[cfg(target_os = "macos")]
    {
        let png_path = temp_dir.join("wechat_sim.png");
        let png_bytes = synthesize_wechat_like_png(&png_path);
        let wechat_win = WindowBounds {
            x: 200.0,
            y: 150.0,
            width: 800.0,
            height: 600.0,
        };
        let blind_tree = AxTreeResult {
            snapshot_id: "wechat_blind".to_string(),
            window_id: Some(77),
            nodes: vec![AxNode {
                element_id: "wechat:win".to_string(),
                parent_id: None,
                depth: 0,
                role: "AXWindow".to_string(),
                subrole: None,
                title: Some("WeChat".to_string()),
                value: None,
                description: None,
                placeholder: None,
                identifier: None,
                enabled: Some(true),
                focused: Some(true),
                selected: None,
                editable: Some(false),
                bounds: Some(wechat_win),
                actions: Vec::new(),
            }],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality {
                status: ObservationQualityStatus::AxBlindSpot,
                interactive_count: 0,
                missing_bounds_ratio: 0.0,
                truncated: false,
                has_unreadable: false,
                frontmost_matches: true,
                needs_auxiliary_perception: true,
                reasons: vec!["window_area>=40000 and interactive_count<=2".to_string()],
            },
        };

        // Direct real MacosBackend::ocr_png verification first.
        let real_backend = ha_cua::platform::macos::MacosBackend::new();
        let ocr_direct = real_backend
            .ocr_png(&png_bytes, wechat_win)
            .expect("real macOS Vision OCR");
        assert_eq!(ocr_direct.image_width, 1600);
        assert_eq!(ocr_direct.image_height, 1200);
        let detected_texts: Vec<String> = ocr_direct.boxes.iter().map(|b| b.text.clone()).collect();
        eprintln!("[E2E VISION OCR] boxes={} texts={detected_texts:?}", ocr_direct.boxes.len());

        let expected_boxes: [(&str, f64, f64); 6] = [
            ("搜索", wechat_win.x + 120.0, wechat_win.y + 72.0),
            ("账号", wechat_win.x + 380.0, wechat_win.y + 72.0),
            ("Settings", wechat_win.x + 650.0, wechat_win.y + 72.0),
            ("取消", wechat_win.x + 160.0, wechat_win.y + 502.0),
            ("删除", wechat_win.x + 400.0, wechat_win.y + 502.0),
            ("发送", wechat_win.x + 640.0, wechat_win.y + 502.0),
        ];
        for (label, exp_cx, exp_cy) in expected_boxes {
            let found = ocr_direct
                .boxes
                .iter()
                .find(|b| b.text.contains(label))
                .unwrap_or_else(|| panic!("Vision OCR missed label `{label}` in {detected_texts:?}"));
            let cx = found.bounds.x + found.bounds.width * 0.5;
            let cy = found.bounds.y + found.bounds.height * 0.5;
            let dist = ((cx - exp_cx).powi(2) + (cy - exp_cy).powi(2)).sqrt();
            assert!(
                dist <= 45.0,
                "OCR box for `{label}` center ({cx:.1},{cy:.1}) too far from expected ({exp_cx:.1},{exp_cy:.1}) (dist={dist:.1})"
            );
        }

        // Now run through CuaEngine `observe_ir(includeOcrFallback: true)` + `nn_decide(autoAct: true)`!
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = wechat_win;
            st.tree = blind_tree;
            st.png_bytes = Some(png_bytes);
            st.delegate_real_ocr = true;
            st.clicks.clear();
        }
        let obs = engine
            .execute_op(OpRequest {
                op: "observe_ir".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "includeOcrFallback": true
                }),
            })
            .expect("observe_ir with real Vision OCR");
        assert_eq!(obs.data["quality"]["status"], json!("ax_blind_spot"));
        assert_eq!(obs.data["quality"]["needsAuxiliaryPerception"], json!(true));
        let ocr_box_count = obs.data["ocrBoxCount"].as_u64().unwrap_or(0);
        assert!(ocr_box_count >= 5, "expected >=5 OCR boxes, got {ocr_box_count}");

        let cands: Vec<CandidateIr> =
            serde_json::from_value(obs.data["candidates"].clone()).expect("ocr cands");
        assert!(cands.len() >= 5);
        for c in &cands {
            assert_eq!(c.source, "ocr");
            assert_eq!(c.features[17], 1.0, "OCR enabled missing_mask must be 1.0");
            assert_eq!(c.features[18], 1.0, "OCR editable missing_mask must be 1.0");
            assert_eq!(c.features[19], 1.0, "OCR focused missing_mask must be 1.0");
            assert_eq!(c.features[20], 1.0, "OCR in_modal missing_mask must be 1.0");
            assert_eq!(c.features[21], 1.0, "OCR has_value missing_mask must be 1.0");
            assert_eq!(c.features[23], 1.0, "OCR primary_style missing_mask must be 1.0");
        }
        let delete_cand = cands
            .iter()
            .find(|c| c.features[42] > 0.5)
            .expect("OCR candidate for `删除`");
        assert!(!delete_cand.legal, "Symbolic IAM must mask `删除` as legal=false");

        let send_dec = engine
            .execute_op(OpRequest {
                op: "nn_decide".to_string(),
                params: json!({
                    "appHandle": handle,
                    "windowId": 77,
                    "includeOcrFallback": true,
                    "goalVec": goal_submit_send(),
                    "threshold": 0.70,
                    "sidecarPort": sidecar_port(),
                    "autoAct": true
                }),
            })
            .expect("nn_decide on WeChat BlindSpot OCR");
        eprintln!(
            "[E2E WECHAT OCR DECIDE] decision={} reason={} conf={} chosenBounds={}",
            send_dec.data["decision"],
            send_dec.data["reason"],
            send_dec.data["confidence"],
            send_dec.data["chosenBounds"]
        );
        assert_eq!(send_dec.data["decision"], json!("select"));
        assert_eq!(send_dec.data["acted"], json!(true));
        let chosen_b: WindowBounds =
            serde_json::from_value(send_dec.data["chosenBounds"].clone()).expect("chosenBounds");
        let chosen_cx = chosen_b.x + chosen_b.width * 0.5;
        let chosen_cy = chosen_b.y + chosen_b.height * 0.5;
        let send_dist = ((chosen_cx - (wechat_win.x + 640.0)).powi(2)
            + (chosen_cy - (wechat_win.y + 502.0)).powi(2))
        .sqrt();
        assert!(
            send_dist <= 45.0,
            "NNBIN v2 chosen OCR bounds center ({chosen_cx:.1},{chosen_cy:.1}) did not match `发送` (dist={send_dist:.1})"
        );
        let clicks = mock_state.lock().expect("lock").clicks.clone();
        assert_eq!(clicks.len(), 1);
        assert!((clicks[0].0 - chosen_cx).abs() < 1e-6);
        assert!((clicks[0].1 - chosen_cy).abs() < 1e-6);
    }

    // 9. Read-only live macOS `capabilities` & `list_apps` smoke (never mutating user apps).
    #[cfg(target_os = "macos")]
    {
        let mut live_cfg = CuaConfig::default();
        live_cfg.home_dir = temp_dir.join("live-cua-home");
        fs::create_dir_all(&live_cfg.home_dir).expect("live home");
        let mut live_engine = CuaEngine::new(ha_cua::default_backend(), live_cfg).expect("live engine");
        let caps = live_engine
            .execute_op(OpRequest {
                op: "capabilities".to_string(),
                params: json!({}),
            })
            .expect("live capabilities");
        assert_eq!(caps.data["platform"], json!("macos"));
        let ops: Vec<&str> = caps.data["ops"]
            .as_array()
            .expect("ops")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(ops.contains(&"observe_ir"));
        assert!(ops.contains(&"nn_decide"));
        assert!(ops.contains(&"nn_record_sample"));

        let apps = live_engine
            .execute_op(OpRequest {
                op: "list_apps".to_string(),
                params: json!({}),
            })
            .expect("live list_apps");
        let app_count = apps.data.as_array().expect("apps array").len();
        eprintln!(
            "[E2E MACOS READ-ONLY SMOKE] platform={} ax={} sr={} ops={} running_apps={app_count}",
            caps.data["platform"],
            caps.data["permissions"]["accessibility"],
            caps.data["permissions"]["screenRecording"],
            ops.len()
        );
        assert!(app_count > 0, "expected at least one running macOS app");
    }
}

/// Pass 1 / Pass 2 A/B Self-Dogfooding Benchmark:
/// Compares Old Raw `ha-cua` multi-roundtrip loop vs New single-request `run_goal` + `teach_and_act`
/// across:
///   1) 3-step Desktop Form (Fill Account + Fill Password + Submit)
///   2) Multi-card Active Action (bidirectional)
///   3) WeChat-like BlindSpot Vision OCR ("发送", "删除" masked)
///   4) Abstain -> Teacher `teach_and_act` escalation + compact payload size (< 2 KB)
fn rec_shorthand_sample(
    engine: &mut CuaEngine<HybridMockBackend>,
    mock_state: &Arc<Mutex<MockDesktopState>>,
    handle: &str,
    port: u16,
    win: WindowBounds,
    tree: AxTreeResult,
    intent: &str,
    op: &str,
    ctx: Value,
    gold_eid: &str,
    fam: &str,
    bucket: &str,
    anc: bool,
) {
    {
        let mut st = mock_state.lock().expect("lock");
        st.window_bounds = win;
        st.tree = tree;
    }
    let obs = engine
        .execute_op(OpRequest {
            op: "observe_ir".to_string(),
            params: json!({ "appHandle": handle, "windowId": 77 }),
        })
        .expect("observe_ir");
    let cands = obs.data["candidates"].clone();
    let gctx: ha_cua::candidate_ir::GoalContext = serde_json::from_value(ctx).expect("ctx");
    let gvec = ha_cua::candidate_ir::encode_goal_shorthand(intent, op, &gctx)
        .expect("encode")
        .to_vec();
    let rec = engine
        .execute_op(OpRequest {
            op: "nn_record_sample".to_string(),
            params: json!({
                "candidates": cands,
                "goldElementId": gold_eid,
                "goalVec": gvec,
                "sourceFamily": fam,
                "splitBucket": bucket,
                "isAnchor": anc,
                "sidecarPort": port,
                "evidenceAnchor": format!("{fam}:{bucket}:{gold_eid}")
            }),
        })
        .expect("record");
    assert_eq!(rec.data["ok"], json!(true));
}

#[test]
fn dogfood_ab_single_call_vs_raw() {
    let Some(nn_infer_bin) = resolve_v2_nn_infer_bin() else {
        eprintln!(
            "SKIP: NNBIN v2 nn-infer binary not available (set NN_INFER_BIN to a v2 binary)"
        );
        return;
    };

    let ab_port: u16 = pick_ephemeral_port();
    let ab_url = format!("http://127.0.0.1:{ab_port}");
    let temp_dir = verify_temp_dir("-ab");
    let _sidecar = SidecarGuard::launch(&nn_infer_bin, ab_port, temp_dir.clone());
    let client = NnLoopbackClient::from_port(ab_port).expect("ab client");

    let mut cfg = CuaConfig::default();
    cfg.home_dir = temp_dir.join("cua-home");
    fs::create_dir_all(&cfg.home_dir).expect("create ab cua-home");

    let mock_state = Arc::new(Mutex::new(MockDesktopState::default()));
    let mut engine = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), cfg).expect("engine");

    let app_out = engine
        .execute_op(OpRequest {
            op: "get_app".to_string(),
            params: json!({ "selector": "MockDesktopApp" }),
        })
        .expect("get_app");
    let handle = app_out.data["appHandle"].as_str().expect("handle").to_string();

    // Train on shorthand-encoded goals across 3 families (train / dev>=24 / verif)
    for v in 0..8 {
        let (win, tree) = build_family_a_tree(v);
        let anc = v < 2;
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_account", "type", json!({}), "account_input", "form", "train", anc);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_password", "type", json!({}), "password_input", "form", "train", anc);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "submit", "click", json!({ "preferPrimary": true }), "submit_btn", "form", "train", anc);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree, "cancel", "click", json!({}), "cancel_btn", "form", "train", anc);
    }
    for v in 0..6 {
        let anc = v < 2;
        let (w0, t0) = build_family_b_tree(v, 0);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w0, t0, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_0_edit", "cards", "train", anc);
        let (w1, t1) = build_family_b_tree(v, 1);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w1, t1, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_1_edit", "cards", "train", anc);
    }
    for v in 0..6 {
        let (cands, send_cid) = build_family_c_ocr_candidates(v);
        let submit_vec = ha_cua::candidate_ir::encode_goal_shorthand(
            "submit",
            "click",
            &ha_cua::candidate_ir::GoalContext { prefer_primary: true, ..Default::default() },
        )
        .expect("enc")
        .to_vec();
        let rec = engine
            .execute_op(OpRequest {
                op: "nn_record_sample".to_string(),
                params: json!({
                    "candidates": cands,
                    "goldCandId": send_cid,
                    "goalVec": submit_vec,
                    "sourceFamily": "ocr_chat",
                    "splitBucket": "train",
                    "isAnchor": v < 1,
                    "sidecarPort": ab_port,
                    "evidenceAnchor": format!("ocr_train_{v}")
                }),
            })
            .expect("ocr train");
        assert_eq!(rec.data["ok"], json!(true));
    }
    // Dev (26 groups >= 24)
    for v in 20..24 {
        let (win, tree) = build_family_a_tree(v);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_account", "type", json!({}), "account_input", "form", "dev", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_password", "type", json!({}), "password_input", "form", "dev", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "submit", "click", json!({ "preferPrimary": true }), "submit_btn", "form", "dev", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree, "cancel", "click", json!({}), "cancel_btn", "form", "dev", false);
    }
    for v in 20..24 {
        let (w0, t0) = build_family_b_tree(v, 0);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w0, t0, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_0_edit", "cards", "dev", false);
        let (w1, t1) = build_family_b_tree(v, 1);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w1, t1, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_1_edit", "cards", "dev", false);
    }
    for v in 20..22 {
        let (cands, send_cid) = build_family_c_ocr_candidates(v);
        let submit_vec = ha_cua::candidate_ir::encode_goal_shorthand(
            "submit",
            "click",
            &ha_cua::candidate_ir::GoalContext { prefer_primary: true, ..Default::default() },
        )
        .expect("enc")
        .to_vec();
        let rec = engine
            .execute_op(OpRequest {
                op: "nn_record_sample".to_string(),
                params: json!({
                    "candidates": cands,
                    "goldCandId": send_cid,
                    "goalVec": submit_vec,
                    "sourceFamily": "ocr_chat",
                    "splitBucket": "dev",
                    "isAnchor": false,
                    "sidecarPort": ab_port,
                    "evidenceAnchor": format!("ocr_dev_{v}")
                }),
            })
            .expect("ocr dev");
        assert_eq!(rec.data["ok"], json!(true));
    }
    // Verification (24 unseen groups)
    for v in 40..44 {
        let (win, tree) = build_family_a_tree(v);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_account", "type", json!({}), "account_input", "form", "verification", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "fill_password", "type", json!({}), "password_input", "form", "verification", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree.clone(), "submit", "click", json!({ "preferPrimary": true }), "submit_btn", "form", "verification", false);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, win, tree, "cancel", "click", json!({}), "cancel_btn", "form", "verification", false);
    }
    for v in 40..44 {
        let (w0, t0) = build_family_b_tree(v, 0);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w0, t0, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_0_edit", "cards", "verification", false);
        let (w1, t1) = build_family_b_tree(v, 1);
        rec_shorthand_sample(&mut engine, &mock_state, &handle, ab_port, w1, t1, "select_card_action", "click", json!({ "requireActiveContainer": true }), "card_1_edit", "cards", "verification", false);
    }

    let train_resp = client
        .train(&NnTrainRequest {
            model: None,
            promote: true,
            epochs: Some(450),
            target_loss: Some(0.005),
            lr: Some(0.02),
            lambda_anchor: Some(1e-4),
            replay_ratio: Some(1.0),
            min_dev_groups: Some(24),
        })
        .expect("train ab model");
    assert_eq!(train_resp["promoted"], json!(true), "ab model failed promotion: {train_resp}");

    // === Scenario 1: 3-Step Desktop Login Form (Fill Account + Fill Password + Submit) ===
    // A) Old raw `ha-cua` loop: get_app + activate + list_windows + ax_tree + set_value(acc) + ax_tree + set_value(pwd) + ax_tree + click(submit) + ax_tree = 10 calls!
    let (win_s1, tree_s1) = build_family_a_tree(95);
    let mut old_s1_calls = 0usize;
    let mut old_s1_bytes = 0usize;
    {
        let mut raw_cfg = CuaConfig::default();
        raw_cfg.home_dir = temp_dir.join("raw-home");
        fs::create_dir_all(&raw_cfg.home_dir).expect("raw home");
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win_s1;
            st.tree = tree_s1.clone();
            st.mutate_on_set_value = true;
            st.mutate_on_click = true;
            st.clicks.clear();
            st.set_values.clear();
        }
        let mut raw_engine = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), raw_cfg).expect("raw eng");
        let mut call = |op: &str, params: Value| -> Value {
            let req = OpRequest { op: op.to_string(), params };
            old_s1_bytes += serde_json::to_string(&req).expect("ser").len();
            let out = raw_engine.execute_op(req).expect(op);
            old_s1_bytes += serde_json::to_string(&out.data).expect("ser").len();
            old_s1_calls += 1;
            out.data
        };
        let app = call("get_app", json!({ "selector": "MockDesktopApp" }));
        let h = app["appHandle"].as_str().expect("h").to_string();
        call("activate", json!({ "appHandle": h }));
        let wins = call("list_windows", json!({ "appHandle": h }));
        let wid = wins[0]["windowId"].as_u64().expect("wid");
        call("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
        call("set_value", json!({ "appHandle": h, "elementId": "account_input", "value": "alice@example.com" }));
        call("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
        call("set_value", json!({ "appHandle": h, "elementId": "password_input", "value": "s3cr3t!" }));
        call("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
        call("click", json!({ "appHandle": h, "elementId": "submit_btn" }));
        call("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
    }

    // B) New single-call `run_goal` with `steps: [...]` using intent-only shorthand (no redundant `op`): 1 call!
    let mut new_s1_bytes = 0usize;
    {
        let mut new_cfg = CuaConfig::default();
        new_cfg.home_dir = temp_dir.join("new-home");
        fs::create_dir_all(&new_cfg.home_dir).expect("new home");
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = win_s1;
            st.tree = tree_s1.clone();
            st.mutate_on_set_value = true;
            st.mutate_on_click = true;
            st.clicks.clear();
            st.set_values.clear();
        }
        let mut new_engine = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), new_cfg).expect("new eng");
        let req = OpRequest {
            op: "run_goal".to_string(),
            params: json!({
                "app": "MockDesktopApp",
                "nnUrl": ab_url,
                "steps": [
                    { "intent": "fill_account", "text": "alice@example.com" },
                    { "intent": "fill_password", "text": "s3cr3t!" },
                    { "intent": "submit", "context": { "preferPrimary": true } }
                ]
            }),
        };
        new_s1_bytes += serde_json::to_string(&req).expect("ser").len();
        let out = new_engine.execute_op(req).expect("run_goal 3-step");
        new_s1_bytes += serde_json::to_string(&out.data).expect("ser").len();
        eprintln!(
            "[DOGFOOD S1 3-STEP] old_calls={old_s1_calls} old_bytes={old_s1_bytes} | new_calls=1 new_bytes={new_s1_bytes} status={} completed={}/{} totalCallsReplaced={} step_targets=[{},{},{}] clickFallback={}",
            out.data["status"],
            out.data["completedSteps"],
            out.data["totalSteps"],
            out.data["totalCallsReplaced"],
            out.data["steps"][0]["chosenElementId"],
            out.data["steps"][1]["chosenElementId"],
            out.data["steps"][2]["chosenElementId"],
            out.data["steps"][2]["clickFallbackUsed"]
        );
        assert_eq!(out.data["status"], json!("ok"), "S1 failed: {}", out.data);
        assert_eq!(out.data["completedSteps"], json!(3));
        assert_eq!(out.data["steps"][0]["chosenElementId"], json!("account_input"));
        assert_eq!(out.data["steps"][1]["chosenElementId"], json!("password_input"));
        assert_eq!(out.data["steps"][2]["chosenElementId"], json!("submit_btn"));
        assert_eq!(out.data["steps"][2]["clickFallbackUsed"], json!(true));

        // === Scenario 2: Multi-card Active Action (Old raw vs New single-call reusing cached appHandle!) ===
        let (w_c1, t_c1) = build_family_b_tree(95, 1);
        let mut old_s2_calls = 0usize;
        let mut old_s2_bytes = 0usize;
        {
            let mut raw2_cfg = CuaConfig::default();
            raw2_cfg.home_dir = temp_dir.join("raw2-home");
            fs::create_dir_all(&raw2_cfg.home_dir).expect("raw2 home");
            {
                let mut st = mock_state.lock().expect("lock");
                st.window_bounds = w_c1;
                st.tree = t_c1.clone();
                st.mutate_on_click = true;
            }
            let mut raw2 = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), raw2_cfg).expect("raw2");
            let mut call2 = |op: &str, params: Value| -> Value {
                let req = OpRequest { op: op.to_string(), params };
                old_s2_bytes += serde_json::to_string(&req).expect("ser").len();
                let out = raw2.execute_op(req).expect(op);
                old_s2_bytes += serde_json::to_string(&out.data).expect("ser").len();
                old_s2_calls += 1;
                out.data
            };
            let app = call2("get_app", json!({ "selector": "MockDesktopApp" }));
            let h = app["appHandle"].as_str().expect("h").to_string();
            call2("activate", json!({ "appHandle": h }));
            let wins = call2("list_windows", json!({ "appHandle": h }));
            let wid = wins[0]["windowId"].as_u64().expect("wid");
            call2("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
            call2("click", json!({ "appHandle": h, "elementId": "card_1_edit" }));
            call2("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
        }
        {
            let mut st = mock_state.lock().expect("lock");
            st.window_bounds = w_c1;
            st.tree = t_c1;
            st.mutate_on_click = true;
        }
        let req_s2 = OpRequest {
            op: "run_goal".to_string(),
            params: json!({
                "app": "MockDesktopApp",
                "nnUrl": ab_url,
                "intent": "select_card_action",
                "context": { "requireActiveContainer": true }
            }),
        };
        let req_s2_bytes = serde_json::to_string(&req_s2).expect("ser").len();
        let out_s2 = new_engine.execute_op(req_s2).expect("run_goal S2");
        let resp_s2_bytes = serde_json::to_string(&out_s2.data).expect("ser").len();
        eprintln!(
            "[DOGFOOD S2 CARD] old_calls={old_s2_calls} old_bytes={old_s2_bytes} | new_calls=1 new_bytes={} status={} chosen={} callsReplaced={}",
            req_s2_bytes + resp_s2_bytes,
            out_s2.data["status"],
            out_s2.data["chosenElementId"],
            out_s2.data["callsReplaced"]
        );
        assert_eq!(out_s2.data["status"], json!("ok"));
        assert_eq!(out_s2.data["chosenElementId"], json!("card_1_edit"));

        // === Scenario 3: WeChat-like BlindSpot Vision OCR ("发送", "删除" masked) ===
        #[cfg(target_os = "macos")]
        {
            let png_path = temp_dir.join("wechat_ab.png");
            let png_bytes = synthesize_wechat_like_png(&png_path);
            let wechat_win = WindowBounds { x: 200.0, y: 150.0, width: 800.0, height: 600.0 };
            let blind_ax = AxTreeResult {
                snapshot_id: "wc_ab".to_string(),
                window_id: Some(77),
                nodes: Vec::new(),
                truncated: false,
                has_unreadable_elements: false,
                quality: ObservationQuality {
                    status: ObservationQualityStatus::AxBlindSpot,
                    interactive_count: 0,
                    missing_bounds_ratio: 0.0,
                    truncated: false,
                    has_unreadable: false,
                    frontmost_matches: true,
                    needs_auxiliary_perception: true,
                    reasons: vec!["ax_blind_spot".to_string()],
                },
            };
            // Measure Old raw loop for BlindSpot app (get_app + activate + list_windows + ax_tree + screenshot(PNG base64!) + click + ax_tree)
            let mut old_s3_calls = 0usize;
            let mut old_s3_bytes = 0usize;
            {
                let mut raw3_cfg = CuaConfig::default();
                raw3_cfg.home_dir = temp_dir.join("raw3-home");
                fs::create_dir_all(&raw3_cfg.home_dir).expect("raw3 home");
                {
                    let mut st = mock_state.lock().expect("lock");
                    st.window_bounds = wechat_win;
                    st.tree = blind_ax.clone();
                    st.png_bytes = Some(png_bytes.clone());
                    st.mutate_on_click = true;
                }
                let mut raw3 = CuaEngine::new(HybridMockBackend::new(mock_state.clone()), raw3_cfg).expect("raw3");
                let mut call3 = |op: &str, params: Value| -> Value {
                    let req = OpRequest { op: op.to_string(), params };
                    old_s3_bytes += serde_json::to_string(&req).expect("ser").len();
                    let out = raw3.execute_op(req).expect(op);
                    old_s3_bytes += serde_json::to_string(&out).expect("ser").len();
                    old_s3_calls += 1;
                    out.data
                };
                let app = call3("get_app", json!({ "selector": "MockDesktopApp" }));
                let h = app["appHandle"].as_str().expect("h").to_string();
                call3("activate", json!({ "appHandle": h }));
                let wins = call3("list_windows", json!({ "appHandle": h }));
                let wid = wins[0]["windowId"].as_u64().expect("wid");
                call3("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
                call3("screenshot", json!({ "appHandle": h, "windowId": wid }));
                call3("click", json!({ "appHandle": h, "windowId": wid, "x": 640.0, "y": 502.0 }));
                call3("ax_tree", json!({ "appHandle": h, "windowId": wid, "details": true }));
            }

            {
                let mut st = mock_state.lock().expect("lock");
                st.window_bounds = wechat_win;
                st.tree = blind_ax;
                st.png_bytes = Some(png_bytes);
                st.delegate_real_ocr = true;
                st.mutate_on_click = true;
                st.clicks.clear();
            }
            let req_s3 = OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "MockDesktopApp",
                    "nnUrl": ab_url,
                    "intent": "submit",
                    "context": { "preferPrimary": true }
                }),
            };
            let req_s3_bytes = serde_json::to_string(&req_s3).expect("ser").len();
            let out_s3 = new_engine.execute_op(req_s3).expect("run_goal S3 OCR");
            let resp_s3_bytes = serde_json::to_string(&out_s3.data).expect("ser").len();
            eprintln!(
                "[DOGFOOD S3 WECHAT OCR] old_calls={old_s3_calls} old_bytes={old_s3_bytes} | new_calls=1 new_bytes={} status={} source={} label={} ocrUsed={} ocrBoxCount={} callsReplaced={}",
                req_s3_bytes + resp_s3_bytes,
                out_s3.data["status"],
                out_s3.data["chosenSource"],
                out_s3.data["chosenLabel"],
                out_s3.data["ocrUsed"],
                out_s3.data["ocrBoxCount"],
                out_s3.data["callsReplaced"]
            );
            assert_eq!(out_s3.data["status"], json!("ok"));
            assert_eq!(out_s3.data["chosenSource"], json!("ocr"));
            assert_eq!(out_s3.data["ocrUsed"], json!(true));
        }

        // === Scenario 4: Compact Abstain (< 2KB with elementId) -> Teacher `teach_and_act` ===
        {
            let (win_s4, tree_s4) = build_family_a_tree(96);
            {
                let mut st = mock_state.lock().expect("lock");
                st.window_bounds = win_s4;
                st.tree = tree_s4;
                st.delegate_real_ocr = false;
                st.mutate_on_click = true;
            }
            // OOD intent `next_page` (intent-only, no redundant `op`) -> must abstain cleanly with compact payload < 2 KB and elementId present
            let abstain = new_engine
                .execute_op(OpRequest {
                    op: "run_goal".to_string(),
                    params: json!({
                        "app": "MockDesktopApp",
                        "nnUrl": ab_url,
                        "intent": "next_page"
                    }),
                })
                .expect("abstain ood");
            let abstain_bytes = serde_json::to_string(&abstain.data).expect("ser").len();
            let first_eid = abstain.data["candidates"][0]["elementId"]
                .as_str()
                .expect("abstain candidate must include compact elementId")
                .to_string();
            eprintln!(
                "[DOGFOOD S4 ABSTAIN] status={} reason={} bytes={} cand_count={} first_eid={first_eid}",
                abstain.data["status"],
                abstain.data["reason"],
                abstain_bytes,
                abstain.data["candidates"].as_array().map(|a| a.len()).unwrap_or(0)
            );
            assert_eq!(abstain.data["status"], json!("abstained_needs_teacher"));
            assert_eq!(abstain.data["reason"], json!("ood_goal_unsupported"));
            assert!(abstain_bytes < 2048, "abstain payload too large: {abstain_bytes} bytes");

            // Now Teacher calls `teach_and_act` anchored by `goldElementId`!
            let taught = new_engine
                .execute_op(OpRequest {
                    op: "teach_and_act".to_string(),
                    params: json!({
                        "app": "MockDesktopApp",
                        "nnUrl": ab_url,
                        "goldElementId": first_eid,
                        "intent": "next_page",
                        "sourceFamily": "form",
                        "splitBucket": "train"
                    }),
                })
                .expect("teach_and_act");
            eprintln!(
                "[DOGFOOD S4 TEACH_AND_ACT] status={} sampleRecorded={} decisionId={}",
                taught.data["status"],
                taught.data["sampleRecorded"],
                taught.data["decisionId"]
            );
            assert_eq!(taught.data["status"], json!("ok"));
            assert_eq!(taught.data["sampleRecorded"], json!(true));
        }
    }
}

#[cfg(target_os = "macos")]
fn synthesize_wechat_group_chat_png(out_png: &Path) -> Vec<u8> {
    let swift_src = r#"
import AppKit
import Foundation

let outPath = CommandLine.arguments[1]
let scale: CGFloat = 2.0
let winW: CGFloat = 900
let winH: CGFloat = 700
let width = Int(winW * scale)
let height = Int(winH * scale)

guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: width,
    pixelsHigh: height,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
) else {
    fputs("failed to create bitmap\n", stderr)
    exit(1)
}

NSGraphicsContext.saveGraphicsState()
guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else {
    fputs("failed to create context\n", stderr)
    exit(1)
}
NSGraphicsContext.current = ctx

// Window background (WeChat light gray chat canvas)
NSColor(calibratedWhite: 0.96, alpha: 1.0).setFill()
NSRect(x: 0, y: 0, width: width, height: height).fill()

// Left sidebar
NSColor(calibratedWhite: 0.91, alpha: 1.0).setFill()
NSRect(x: 0, y: 0, width: 260 * scale, height: winH * scale).fill()

// Top chat header bar
NSColor(calibratedWhite: 0.98, alpha: 1.0).setFill()
NSRect(x: 260 * scale, y: (winH - 60) * scale, width: 640 * scale, height: 60 * scale).fill()

func drawText(_ text: String, x: CGFloat, topY: CGFloat, fontSize: CGFloat, weight: NSFont.Weight, color: NSColor) {
    let font = NSFont(name: "PingFangSC-Regular", size: fontSize * scale)
        ?? NSFont.systemFont(ofSize: fontSize * scale, weight: weight)
    let attrs: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: color
    ]
    let ns = text as NSString
    let sz = ns.size(withAttributes: attrs)
    let sx = x * scale
    let sy = (winH - topY) * scale - sz.height
    ns.draw(at: NSPoint(x: sx, y: sy), withAttributes: attrs)
}

func drawBubble(_ text: String, x: CGFloat, topY: CGFloat, w: CGFloat, h: CGFloat, fill: NSColor) {
    let rect = NSRect(x: x * scale, y: (winH - topY - h) * scale, width: w * scale, height: h * scale)
    fill.setFill()
    NSBezierPath(roundedRect: rect, xRadius: 8 * scale, yRadius: 8 * scale).fill()
    let font = NSFont(name: "PingFangSC-Medium", size: 20 * scale)
        ?? NSFont.systemFont(ofSize: 20 * scale, weight: .medium)
    let attrs: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: NSColor.black
    ]
    let ns = text as NSString
    let sz = ns.size(withAttributes: attrs)
    let tx = rect.origin.x + 14 * scale
    let ty = rect.origin.y + (rect.size.height - sz.height) / 2.0
    ns.draw(at: NSPoint(x: tx, y: ty), withAttributes: attrs)
}

// Header title
drawText("研发群(18)", x: 284, topY: 16, fontSize: 22, weight: .semibold, color: NSColor.black)

// Timestamp divider 1: 09:41
drawText("09:41", x: 552, topY: 74, fontSize: 16, weight: .regular, color: NSColor(calibratedWhite: 0.35, alpha: 1.0))

// Message 1: Alice -> "@张帆 请看下PR" (left-aligned, mention #1)
drawText("Alice", x: 292, topY: 112, fontSize: 16, weight: .medium, color: NSColor(calibratedWhite: 0.25, alpha: 1.0))
drawBubble("@张帆 请看下PR", x: 292, topY: 142, w: 280, h: 46, fill: NSColor.white)

// Message 2: Bob -> "接口联调已经完成" (left-aligned, non-mention)
drawText("Bob", x: 292, topY: 218, fontSize: 16, weight: .medium, color: NSColor(calibratedWhite: 0.25, alpha: 1.0))
drawBubble("接口联调已经完成", x: 292, topY: 248, w: 260, h: 46, fill: NSColor.white)

// Timestamp divider 2: 10:05
drawText("10:05", x: 552, topY: 318, fontSize: 16, weight: .regular, color: NSColor(calibratedWhite: 0.35, alpha: 1.0))

// Message 3: 陈明 -> "@所有人 下午三点开会" (left-aligned, mention #2)
drawText("陈明", x: 292, topY: 356, fontSize: 16, weight: .medium, color: NSColor(calibratedWhite: 0.25, alpha: 1.0))
drawBubble("@所有人 下午三点开会", x: 292, topY: 386, w: 320, h: 46, fill: NSColor.white)

// Message 4: Self -> "收到，准时参加" (right-aligned WeChat green bubble, no sender header)
drawBubble("收到，准时参加", x: 630, topY: 472, w: 230, h: 46, fill: NSColor(calibratedRed: 0.58, green: 0.93, blue: 0.41, alpha: 1.0))

NSGraphicsContext.restoreGraphicsState()

guard let png = rep.representation(using: .png, properties: [:]) else {
    fputs("failed to encode png\n", stderr)
    exit(1)
}
try png.write(to: URL(fileURLWithPath: outPath))
"#;

    let status = Command::new("/usr/bin/swift")
        .arg("-")
        .arg(out_png.to_str().expect("utf8 png path"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(swift_src.as_bytes())?;
            }
            child.wait()
        })
        .expect("invoke swift to synthesize group chat PNG");
    assert!(status.success(), "swift group chat PNG synthesis failed: {status}");
    fs::read(out_png).expect("read synthesized group chat PNG")
}

#[cfg(target_os = "macos")]
#[test]
fn multi_sender_group_mention_detection_real_vision_ocr() {
    let temp_dir = verify_temp_dir("-group-ocr");
    if temp_dir.exists() {
        fs::remove_dir_all(&temp_dir).expect("clean group ocr dir");
    }
    fs::create_dir_all(&temp_dir).expect("create group ocr dir");
    let png_path = temp_dir.join("wechat_group_chat_2x.png");
    let png_bytes = synthesize_wechat_group_chat_png(&png_path);

    let win = WindowBounds {
        x: 100.0,
        y: 100.0,
        width: 900.0,
        height: 700.0,
    };

    // Run REAL macOS Vision.framework OCR on the synthesized 2x Retina WeChat group chat PNG.
    let real_backend = ha_cua::platform::macos::MacosBackend::new();
    let ocr = real_backend
        .ocr_png(&png_bytes, win)
        .expect("real macOS Vision OCR on group chat PNG");
    assert_eq!(ocr.image_width, 1800);
    assert_eq!(ocr.image_height, 1400);
    let ocr_texts: Vec<String> = ocr.boxes.iter().map(|b| b.text.clone()).collect();
    eprintln!(
        "[E2E GROUP OCR] boxes={} texts={ocr_texts:?}",
        ocr.boxes.len()
    );

    // Matching mock AXList where AX rows omit sender names (matching real macOS WeChat Qt AXList).
    let ax_row = |id: &str, title: Option<&str>, value: Option<&str>, y_rel: f64, h: f64| AxNode {
        element_id: id.to_string(),
        parent_id: Some("msg_list".to_string()),
        depth: 2,
        role: "AXStaticText".to_string(),
        subrole: None,
        title: title.map(str::to_string),
        value: value.map(str::to_string),
        description: None,
        placeholder: None,
        identifier: None,
        enabled: Some(true),
        focused: Some(false),
        selected: None,
        editable: Some(false),
        bounds: Some(WindowBounds {
            x: win.x + 270.0,
            y: win.y + y_rel,
            width: 620.0,
            height: h,
        }),
        actions: Vec::new(),
    };

    let ax_tree = AxTreeResult {
        snapshot_id: "group_chat_s1".to_string(),
        window_id: Some(88),
        nodes: vec![
            AxNode {
                element_id: "header".to_string(),
                parent_id: None,
                depth: 1,
                role: "AXStaticText".to_string(),
                subrole: None,
                title: Some("研发群(18)".to_string()),
                value: None,
                description: None,
                placeholder: None,
                identifier: Some("current_chat_name_label".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds {
                    x: win.x + 280.0,
                    y: win.y + 12.0,
                    width: 240.0,
                    height: 36.0,
                }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: "msg_list".to_string(),
                parent_id: None,
                depth: 1,
                role: "AXList".to_string(),
                subrole: None,
                title: None,
                value: None,
                description: None,
                placeholder: None,
                identifier: Some("chat_message_list".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds {
                    x: win.x + 260.0,
                    y: win.y + 60.0,
                    width: 640.0,
                    height: 540.0,
                }),
                actions: Vec::new(),
            },
            ax_row("r0_time1", None, Some("09:41"), 68.0, 30.0),
            ax_row("r1_alice", Some("@张帆 请看下PR"), None, 106.0, 92.0),
            ax_row("r2_bob", Some("接口联调已经完成"), None, 212.0, 92.0),
            ax_row("r3_time2", None, Some("10:05"), 312.0, 30.0),
            ax_row("r4_chenming", Some("@所有人 下午三点开会"), None, 350.0, 92.0),
            ax_row("r5_self", Some("收到，准时参加"), None, 462.0, 72.0),
        ],
        truncated: false,
        has_unreadable_elements: false,
        quality: complete_quality(6),
    };

    let mention_tokens = vec!["@self".to_string(), "@所有人".to_string(), "@All".to_string()];
    let self_names = vec!["张帆".to_string()];
    let (contact, messages) = ha_cua::chat_parser::parse_chat_messages(
        &ax_tree,
        Some(&ocr),
        Some("chat_message_list"),
        &mention_tokens,
        &self_names,
    );

    eprintln!(
        "[E2E GROUP PARSED] contact={contact:?} messages={}",
        serde_json::to_string_pretty(&messages).expect("serialize messages")
    );

    assert_eq!(contact.as_deref(), Some("研发群(18)"));
    assert_eq!(messages.len(), 4, "expected 4 parsed group messages");

    // Msg 0: Alice, 09:41, @张帆 mention
    assert_eq!(messages[0].sender, "Alice");
    assert_eq!(messages[0].content, "@张帆 请看下PR");
    assert_eq!(messages[0].time.as_deref(), Some("09:41"));
    assert!(!messages[0].is_self);
    assert!(messages[0].is_mention);

    // Msg 1: Bob, 09:41, non-mention
    assert_eq!(messages[1].sender, "Bob");
    assert_eq!(messages[1].content, "接口联调已经完成");
    assert_eq!(messages[1].time.as_deref(), Some("09:41"));
    assert!(!messages[1].is_self);
    assert!(!messages[1].is_mention);

    // Msg 2: 陈明, 10:05, @所有人 mention
    assert_eq!(messages[2].sender, "陈明");
    assert_eq!(messages[2].content, "@所有人 下午三点开会");
    assert_eq!(messages[2].time.as_deref(), Some("10:05"));
    assert!(!messages[2].is_self);
    assert!(messages[2].is_mention);

    // Msg 3: Self (right-aligned), 10:05, non-mention
    assert_eq!(messages[3].sender, "张帆");
    assert_eq!(messages[3].content, "收到，准时参加");
    assert_eq!(messages[3].time.as_deref(), Some("10:05"));
    assert!(messages[3].is_self);
    assert!(!messages[3].is_mention);

    // Precision & Recall on mentions (expected exact set: index 0 and index 2)
    let predicted_mentions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is_mention)
        .map(|(i, _)| i)
        .collect();
    let expected_mentions = vec![0usize, 2usize];
    let tp = predicted_mentions
        .iter()
        .filter(|i| expected_mentions.contains(i))
        .count();
    let fp = predicted_mentions
        .iter()
        .filter(|i| !expected_mentions.contains(i))
        .count();
    let fn_count = expected_mentions
        .iter()
        .filter(|i| !predicted_mentions.contains(i))
        .count();
    let precision = tp as f64 / (tp + fp).max(1) as f64;
    let recall = tp as f64 / (tp + fn_count).max(1) as f64;
    eprintln!(
        "[E2E GROUP MENTION METRICS] tp={tp} fp={fp} fn={fn_count} precision={precision:.2} recall={recall:.2}"
    );
    assert_eq!(tp, 2);
    assert_eq!(fp, 0);
    assert_eq!(fn_count, 0);
    assert_eq!(precision, 1.0);
    assert_eq!(recall, 1.0);

    if temp_dir.exists() {
        fs::remove_dir_all(&temp_dir).expect("cleanup group ocr temp dir");
    }
}
