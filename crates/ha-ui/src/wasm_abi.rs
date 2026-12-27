//! Dependency-free WebAssembly C-ABI Host Boundary (`wasm32-unknown-unknown`).
//!
//! Compiles directly with `cargo build --target wasm32-unknown-unknown -p ha-ui` without requiring
//! `npm`, `node_modules`, or JS bundler shims. Exposes a minimal JSON command/patch ring buffer +
//! typed `HostHttpEffect` / `BridgeCommand` / `sseUrl` descriptors so `/v2/` and all 4 native
//! WebView hosts drive `UiV2AppStore`, render `C1`..`C7`, and sync live with `ha-server`.
//! Uses a direct zero-float JSON serializer for `WasmUiResponse` so `serde_json::ser` and `flt2dec`
//! never bloat the WASM binary.

use crate::chips::{
    render_app_shell_chip, render_app_shell_slots, render_borderless_stream_chip,
    render_ceo_pulse_ckpt_chip, render_composer_dock_chip, render_composer_inject_drawer_chip,
    render_dual_layer_settings_chip, render_project_global_panels_chip, render_space_index_chip,
};
use crate::icons::{lookup_icon_by_key, lookup_icon_glyph, render_icon_svg, DotSemantic, IconId};
use crate::live_sync::{enable_live_sync_and_queue_hydration, parse_client_bootstrap_value};
use crate::ops::{
    classify_endpoint_profile, normalize_daemon_endpoint, render_safe_markdown_html, BridgeCommand,
    ConnProfileKind, DomPatch, DrawerKind, HostHttpEffect, HttpMethod, PrimaryScene, SettingsLayer,
    ShellFormFactor, ShellProjection,
};
use crate::store::{UiV2Action, UiV2AppStore};
use serde_json::Value;
use std::cell::RefCell;

#[derive(Debug, Clone, Default)]
pub struct WasmUiPayload {
    pub projection: Option<ShellProjection>,
    pub ceo_pulse_dot: Option<DotSemantic>,
    pub pending_approvals: Option<usize>,
    pub active_agent_key: Option<String>,
    pub active_project_id: Option<String>,
    pub active_session_id: Option<String>,
    pub active_center_tab: Option<String>,
    pub active_drill_task_id: Option<String>,
    pub drawer_kind: Option<DrawerKind>,
    pub panel_tab: Option<String>,
    pub settings_layer: Option<SettingsLayer>,
    pub patches: Vec<DomPatch>,
    pub http_effects: Vec<HostHttpEffect>,
    pub bridge_commands: Vec<BridgeCommand>,
    pub sse_url: Option<String>,
    pub shell_html: Option<String>,
    pub shell_diff_json: Option<String>,
    pub session_seen_at_json: Option<String>,
    pub surface: Option<String>,
    pub html: Option<String>,
    pub normalized_url: Option<String>,
    pub profile: Option<ConnProfileKind>,
    pub label: Option<String>,
    pub svg: Option<String>,
}

impl WasmUiPayload {
    /// Attaches the canonical route state consumed by the web shell to sync `project/agent/session/panel/task` URL params.
    fn with_route_state(mut self, store: &UiV2AppStore) -> Self {
        self.active_session_id = Some(store.active_session_id.clone());
        self.active_center_tab = Some(store.active_center_tab.clone());
        self.active_drill_task_id = store.active_drill_task_id.clone();
        self
    }
}

#[derive(Debug, Clone)]
pub struct WasmUiResponse {
    pub ok: bool,
    pub scene: PrimaryScene,
    pub form_factor: &'static str,
    pub payload: WasmUiPayload,
    pub error: Option<String>,
}

fn push_json_str(out: &mut String, raw: &str) {
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                out.push_str("\\u00");
                let hi = (code >> 4) & 0x0f;
                let lo = code & 0x0f;
                out.push(char::from(if hi < 10 {
                    b'0' + hi as u8
                } else {
                    b'a' + (hi as u8 - 10)
                }));
                out.push(char::from(if lo < 10 {
                    b'0' + lo as u8
                } else {
                    b'a' + (lo as u8 - 10)
                }));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn scene_wire(s: PrimaryScene) -> &'static str {
    match s {
        PrimaryScene::CeoOriginHome => "ceo_origin_home",
        PrimaryScene::ProjectExplicitSession => "project_explicit_session",
        PrimaryScene::ImplicitReadonlyDrill => "implicit_readonly_drill",
    }
}

fn dot_wire(d: DotSemantic) -> &'static str {
    match d {
        DotSemantic::None => "none",
        DotSemantic::Normal => "normal",
        DotSemantic::Abnormal => "abnormal",
    }
}

fn drawer_kind_wire(k: DrawerKind) -> &'static str {
    match k {
        DrawerKind::BentoHub => "bento_hub",
        DrawerKind::ComposerInject => "composer_inject",
        DrawerKind::ModelPicker => "model_picker",
        DrawerKind::McpPicker => "mcp_picker",
        DrawerKind::AllowedPaths => "allowed_paths",
        DrawerKind::CeoPulseApprovals => "ceo_pulse_approvals",
        DrawerKind::ContextLayers => "context_layers",
        DrawerKind::MediaPreview => "media_preview",
        DrawerKind::HtmlPreview => "html_preview",
        DrawerKind::MarkdownPreview => "markdown_preview",
        DrawerKind::ChangesDiff => "changes_diff",
        DrawerKind::ProjectOrGlobalPanel => "project_or_global_panel",
        DrawerKind::DualLayerSettings => "dual_layer_settings",
        DrawerKind::MobileExec => "mobile_exec",
    }
}

fn settings_layer_wire(l: SettingsLayer) -> &'static str {
    match l {
        SettingsLayer::ClientConnectionAndAccount => "client_connection_and_account",
        SettingsLayer::RemoteServerAndProviders => "remote_server_and_providers",
    }
}

fn profile_wire(p: ConnProfileKind) -> &'static str {
    match p {
        ConnProfileKind::Tailscale => "tailscale",
        ConnProfileKind::Lan => "lan",
        ConnProfileKind::Localhost => "localhost",
        ConnProfileKind::Relay => "relay",
    }
}

fn push_dom_patch_json(out: &mut String, p: &DomPatch) {
    out.push_str("{\"op\":");
    match p {
        DomPatch::ToggleClass {
            selector,
            class_name,
            enabled,
        } => {
            out.push_str("\"toggle_class\",\"selector\":");
            push_json_str(out, selector);
            out.push_str(",\"class_name\":");
            push_json_str(out, class_name);
            out.push_str(if *enabled {
                ",\"enabled\":true"
            } else {
                ",\"enabled\":false"
            });
        }
        DomPatch::SetInputValue { selector, value } => {
            out.push_str("\"set_input_value\",\"selector\":");
            push_json_str(out, selector);
            out.push_str(",\"value\":");
            push_json_str(out, value);
        }
    }
    out.push('}');
}

fn push_bridge_cmd_json(out: &mut String, cmd: &BridgeCommand) {
    out.push_str("{\"action\":");
    push_json_str(out, cmd.action_name());
    match cmd {
        BridgeCommand::SwitchEndpoint { base_url } => {
            out.push_str(",\"baseUrl\":");
            push_json_str(out, base_url);
        }
        BridgeCommand::ToggleSandbox { enabled } => {
            out.push_str(if *enabled {
                ",\"enabled\":true"
            } else {
                ",\"enabled\":false"
            });
        }
        BridgeCommand::RestartLocalDaemon
        | BridgeCommand::RequestStoragePermission
        | BridgeCommand::GetLocalKernelStatus
        | BridgeCommand::GetStorageStatus
        | BridgeCommand::GetSandboxStatus
        | BridgeCommand::InstallSandbox
        | BridgeCommand::UninstallSandbox
        | BridgeCommand::OpenPermissionSetup => {}
    }
    out.push('}');
}

impl WasmUiResponse {
    #[inline(never)]
    pub fn to_json_string(&self) -> String {
        let approx = self
            .payload
            .shell_html
            .as_ref()
            .map_or(512, |s| s.len() + 512);
        let mut out = String::with_capacity(approx);
        out.push_str(if self.ok {
            "{\"ok\":true,\"scene\":"
        } else {
            "{\"ok\":false,\"scene\":"
        });
        push_json_str(&mut out, scene_wire(self.scene));
        out.push_str(",\"formFactor\":");
        push_json_str(&mut out, self.form_factor);
        out.push_str(",\"payload\":{");

        let mut sep = false;
        let mut comma = |buf: &mut String| {
            if sep {
                buf.push(',');
            }
            sep = true;
        };

        let p = &self.payload;
        if let Some(proj) = p.projection {
            comma(&mut out);
            out.push_str("\"projection\":{\"tier\":");
            push_json_str(&mut out, proj.tier.as_str());
            out.push_str(",\"formFactor\":");
            push_json_str(&mut out, form_factor_name(proj));
            out.push_str(if proj.left_space_docked {
                ",\"leftSpaceDocked\":true"
            } else {
                ",\"leftSpaceDocked\":false"
            });
            out.push_str(if proj.left_sheet_overlay_open {
                ",\"leftSheetOverlayOpen\":true"
            } else {
                ",\"leftSheetOverlayOpen\":false"
            });
            out.push_str(if proj.right_drawer_docked {
                ",\"rightDrawerDocked\":true"
            } else {
                ",\"rightDrawerDocked\":false"
            });
            out.push_str(if proj.right_drawer_overlay_open {
                ",\"rightDrawerOverlayOpen\":true"
            } else {
                ",\"rightDrawerOverlayOpen\":false"
            });
            out.push_str(if proj.bottom_drawer_sheet_open {
                ",\"bottomDrawerSheetOpen\":true}"
            } else {
                ",\"bottomDrawerSheetOpen\":false}"
            });
        }
        if let Some(dot) = p.ceo_pulse_dot {
            comma(&mut out);
            out.push_str("\"ceoPulseDot\":");
            push_json_str(&mut out, dot_wire(dot));
        }
        if let Some(cnt) = p.pending_approvals {
            comma(&mut out);
            out.push_str("\"pendingApprovals\":");
            out.push_str(&cnt.to_string());
        }
        if let Some(dk) = p.drawer_kind {
            comma(&mut out);
            out.push_str("\"drawerKind\":");
            push_json_str(&mut out, drawer_kind_wire(dk));
        }
        if let Some(sl) = p.settings_layer {
            comma(&mut out);
            out.push_str("\"settingsLayer\":");
            push_json_str(&mut out, settings_layer_wire(sl));
        }
        if let Some(pr) = p.profile {
            comma(&mut out);
            out.push_str("\"profile\":");
            push_json_str(&mut out, profile_wire(pr));
        }
        for (k, opt_v) in [
            ("activeAgentKey", p.active_agent_key.as_deref()),
            ("activeProjectId", p.active_project_id.as_deref()),
            ("activeSessionId", p.active_session_id.as_deref()),
            ("activeCenterTab", p.active_center_tab.as_deref()),
            ("activeDrillTaskId", p.active_drill_task_id.as_deref()),
            ("panelTab", p.panel_tab.as_deref()),
            ("sseUrl", p.sse_url.as_deref()),
            ("shellHtml", p.shell_html.as_deref()),
            ("surface", p.surface.as_deref()),
            ("html", p.html.as_deref()),
            ("normalizedUrl", p.normalized_url.as_deref()),
            ("label", p.label.as_deref()),
            ("svg", p.svg.as_deref()),
        ] {
            if let Some(val) = opt_v {
                comma(&mut out);
                push_json_str(&mut out, k);
                out.push(':');
                push_json_str(&mut out, val);
            }
        }
        if let Some(ref diff_json) = p.shell_diff_json {
            comma(&mut out);
            out.push_str("\"shellDiff\":");
            out.push_str(diff_json);
        }
        if let Some(ref seen_json) = p.session_seen_at_json {
            comma(&mut out);
            out.push_str("\"sessionSeenAt\":");
            out.push_str(seen_json);
        }
        if !p.patches.is_empty() {
            comma(&mut out);
            out.push_str("\"patches\":[");
            for (i, patch) in p.patches.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_dom_patch_json(&mut out, patch);
            }
            out.push(']');
        }
        if !p.http_effects.is_empty() {
            comma(&mut out);
            out.push_str("\"httpEffects\":[");
            for (i, ef) in p.http_effects.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"tag\":");
                push_json_str(&mut out, &ef.tag);
                out.push_str(",\"request\":{\"method\":");
                out.push_str(match ef.request.method {
                    HttpMethod::Get => "\"GET\"",
                    HttpMethod::Post => "\"POST\"",
                    HttpMethod::Put => "\"PUT\"",
                    HttpMethod::Delete => "\"DELETE\"",
                });
                out.push_str(",\"url\":");
                push_json_str(&mut out, &ef.request.url);
                out.push_str(",\"routeKey\":");
                push_json_str(&mut out, &ef.request.route_key);
                out.push_str(",\"headers\":[");
                for (hi, (hk, hv)) in ef.request.headers.iter().enumerate() {
                    if hi > 0 {
                        out.push(',');
                    }
                    out.push('[');
                    push_json_str(&mut out, hk);
                    out.push(',');
                    push_json_str(&mut out, hv);
                    out.push(']');
                }
                out.push(']');
                if let Some(ref b) = ef.request.body_json {
                    out.push_str(",\"bodyJson\":");
                    push_json_str(&mut out, b);
                }
                out.push_str("}}");
            }
            out.push(']');
        }
        if !p.bridge_commands.is_empty() {
            comma(&mut out);
            out.push_str("\"bridgeCommands\":[");
            for (i, bc) in p.bridge_commands.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_bridge_cmd_json(&mut out, bc);
            }
            out.push(']');
        }
        out.push_str("},\"error\":");
        match &self.error {
            Some(e) => push_json_str(&mut out, e),
            None => out.push_str("null"),
        }
        out.push('}');
        out
    }
}

fn fnv1a_64_slot(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Default)]
struct SlotHashCache {
    shell_class: Option<u64>,
    backdrop_hidden: Option<bool>,
    danger: Option<u64>,
    left_class: Option<u64>,
    left: Option<u64>,
    top: Option<u64>,
    stream: Option<u64>,
    composer: Option<u64>,
    drawer_open: Option<bool>,
    drawer_class: Option<u64>,
    drawer_title: Option<u64>,
    drawer_head: Option<u64>,
    drawer_body: Option<u64>,
}

fn compute_shell_diff_json(store: &UiV2AppStore, cache: &mut SlotHashCache) -> Result<String, String> {
    let slots = render_app_shell_slots(store, true)?;
    let mut out = String::with_capacity(256);
    out.push('{');
    let mut sep = false;
    let mut comma = |buf: &mut String| {
        if sep {
            buf.push(',');
        }
        sep = true;
    };

    macro_rules! diff_str_slot {
        ($field:ident, $wire:literal, $val:expr) => {{
            let v: &str = $val;
            let h = fnv1a_64_slot(v.as_bytes());
            if cache.$field != Some(h) {
                cache.$field = Some(h);
                comma(&mut out);
                out.push_str($wire);
                push_json_str(&mut out, v);
            }
        }};
    }

    diff_str_slot!(shell_class, "\"shellClass\":", &slots.shell_class);
    if cache.backdrop_hidden != Some(slots.backdrop_hidden) {
        cache.backdrop_hidden = Some(slots.backdrop_hidden);
        comma(&mut out);
        out.push_str(if slots.backdrop_hidden {
            "\"backdropHidden\":true"
        } else {
            "\"backdropHidden\":false"
        });
    }
    diff_str_slot!(danger, "\"dangerHtml\":", &slots.danger_html);
    diff_str_slot!(left_class, "\"leftClass\":", &slots.left_class);
    if let Some(ref lh) = slots.left_html {
        diff_str_slot!(left, "\"leftHtml\":", lh.as_str());
    }
    diff_str_slot!(top, "\"topHtml\":", &slots.top_html);
    diff_str_slot!(stream, "\"streamHtml\":", &slots.stream_html);
    diff_str_slot!(composer, "\"composerHtml\":", &slots.composer_html);
    if cache.drawer_open != Some(slots.drawer_open) {
        cache.drawer_open = Some(slots.drawer_open);
        comma(&mut out);
        out.push_str(if slots.drawer_open {
            "\"drawerOpen\":true"
        } else {
            "\"drawerOpen\":false"
        });
    }
    diff_str_slot!(drawer_class, "\"drawerClass\":", &slots.drawer_class);
    diff_str_slot!(drawer_title, "\"drawerTitle\":", slots.drawer_title);
    diff_str_slot!(drawer_head, "\"drawerHeadHtml\":", &slots.drawer_head_html);
    diff_str_slot!(drawer_body, "\"drawerBodyHtml\":", &slots.drawer_body_html);

    out.push('}');
    Ok(out)
}

struct WasmRuntimeCell {
    store: UiV2AppStore,
    last_output: Vec<u8>,
    slot_hashes: SlotHashCache,
}

impl Default for WasmRuntimeCell {
    fn default() -> Self {
        Self {
            store: UiV2AppStore::new(392),
            last_output: Vec::new(),
            slot_hashes: SlotHashCache::default(),
        }
    }
}

thread_local! {
    static WASM_CELL: RefCell<WasmRuntimeCell> = RefCell::new(WasmRuntimeCell::default());
}

fn form_factor_name(proj: ShellProjection) -> &'static str {
    match proj.form_factor {
        ShellFormFactor::MobileFourCorner => "MobileFourCorner",
        ShellFormFactor::DesktopDockedSplit => "DesktopDockedSplit",
    }
}

fn render_named_surface(store: &UiV2AppStore, surface: &str) -> Result<String, String> {
    match surface.trim() {
        "shell" | "c1" => render_app_shell_chip(store),
        "spaces" | "c2" => render_space_index_chip(store),
        "stream" | "c3" => render_borderless_stream_chip(store),
        "composer" | "c4" => render_composer_dock_chip(store),
        "inject" | "c4_drawer" => Ok(render_composer_inject_drawer_chip(store)),
        "pulse" | "c5" => render_ceo_pulse_ckpt_chip(store),
        "panels" | "c6" => render_project_global_panels_chip(store),
        "settings" | "c7" => render_dual_layer_settings_chip(store),
        other => Err(format!("未知 UI V2 芯片挂载面 `{other}`")),
    }
}

fn err_response(store: &UiV2AppStore, msg: String) -> WasmUiResponse {
    let proj = store.drawer.project();
    WasmUiResponse { ok: false, scene: store.scene, form_factor: form_factor_name(proj), payload: WasmUiPayload::default(), error: Some(msg), }
}

fn drain_effects(
    store: &mut UiV2AppStore,
) -> (Vec<HostHttpEffect>, Vec<BridgeCommand>, Option<String>) {
    let http_effects = std::mem::take(&mut store.pending_http_effects);
    let bridge_commands = std::mem::take(&mut store.pending_bridge_commands);
    let sse_url = store.sse_stream_url.clone();
    (http_effects, bridge_commands, sse_url)
}

fn take_dirty_session_seen_json(store: &mut UiV2AppStore) -> Option<String> {
    if !store.session_seen_dirty {
        return None;
    }
    store.session_seen_dirty = false;
    let mut entries: Vec<(&String, &i64)> = store.session_seen_at_ms.iter().collect();
    if entries.len() > 200 {
        entries.sort_by(|a, b| b.1.cmp(a.1));
        entries.truncate(200);
    }
    let mut out = String::with_capacity(entries.len() * 48 + 2);
    out.push('{');
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, k);
        out.push(':');
        out.push_str(&v.to_string());
    }
    out.push('}');
    Some(out)
}

fn parse_session_seen_map(val: &Value) -> std::collections::BTreeMap<String, i64> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(obj) = val.get("session_seen_at").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(ts) = v.as_i64().filter(|&n| n > 0) {
                out.insert(k.clone(), ts);
            }
        }
    }
    out
}

/// Pure Rust command dispatcher shared by both native unit tests and the `wasm32` C-ABI entrypoint.
#[inline(never)]
pub fn dispatch_ui_command_json(input_json: &str) -> String {
    let parsed: Result<Value, _> = serde_json::from_str(input_json);
    let resp = WASM_CELL.with(|cell| {
        let mut rt = cell.borrow_mut();
        let val = match parsed {
            Ok(v) => v,
            Err(_) => return err_response(&rt.store, "invalid command json".to_string()),
        };
        let Some(cmd) = val.get("cmd").and_then(Value::as_str) else {
            return err_response(&rt.store, "missing `cmd` field".to_string());
        };

        match cmd {
            "boot" => {
                let width = val
                    .get("viewport_width_px")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(392);
                rt.store = UiV2AppStore::new(width);
                rt.slot_hashes = SlotHashCache::default();
                let now_ms = val.get("now_ms").and_then(Value::as_i64);
                let seen_map = parse_session_seen_map(&val);
                rt.store.hydrate_session_seen_map(now_ms, seen_map);
                let live_sync = val
                    .get("live_sync")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if live_sync {
                    let base_override = val.get("daemon_base_url").and_then(Value::as_str);
                    let bearer_override = val.get("bearer_token").and_then(Value::as_str);
                    let bootstrap = val
                        .get("bootstrap")
                        .filter(|b| b.is_object())
                        .map(parse_client_bootstrap_value);
                    enable_live_sync_and_queue_hydration(
                        &mut rt.store,
                        base_override,
                        bearer_override,
                        bootstrap,
                    );
                }
                let proj = rt.store.drawer.project();
                let shell_html = render_app_shell_chip(&rt.store).ok();
                let (http_effects, bridge_commands, sse_url) = drain_effects(&mut rt.store);
                let session_seen_at_json = take_dirty_session_seen_json(&mut rt.store);
                WasmUiResponse {
                    ok: true,
                    scene: rt.store.scene,
                    form_factor: form_factor_name(proj),
                    payload: WasmUiPayload {
                        projection: Some(proj),
                        ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                        pending_approvals: Some(rt.store.ceo_pending_approval_count()),
                        active_agent_key: Some(rt.store.active_agent_key.clone()),
                        active_project_id: Some(rt.store.active_project_id.clone()),
                        http_effects,
                        bridge_commands,
                        sse_url,
                        shell_html,
                        session_seen_at_json,
                        ..WasmUiPayload::default()
                    }.with_route_state(&rt.store),
                    error: None,
                }
            }
            "navigate" => {
                rt.store
                    .update_clock_ms(val.get("now_ms").and_then(Value::as_i64));
                let action_key = val
                    .get("action_key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match rt.store.apply_action(UiV2Action::Route { action_key }) {
                    Ok(patches) => {
                        let proj = rt.store.drawer.project();
                        let (http_effects, bridge_commands, sse_url) = drain_effects(&mut rt.store);
                        let session_seen_at_json = take_dirty_session_seen_json(&mut rt.store);
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                projection: Some(proj),
                                active_agent_key: Some(rt.store.active_agent_key.clone()),
                                active_project_id: Some(rt.store.active_project_id.clone()),
                                drawer_kind: Some(rt.store.drawer.drawer_kind),
                                panel_tab: Some(rt.store.drawer.active_panel_tab.clone()),
                                settings_layer: Some(rt.store.drawer.settings_layer),
                                patches,
                                http_effects,
                                bridge_commands,
                                sse_url,
                                session_seen_at_json,
                                ..WasmUiPayload::default()
                            }.with_route_state(&rt.store),
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "dispatch_action" => {
                rt.store.update_clock_ms(val.get("now_ms").and_then(Value::as_i64));
                let Some(act_val) = val.get("action") else {
                    return err_response(&rt.store, "missing `action` object".to_string());
                };
                let action = match UiV2Action::from_json_value(act_val) {
                    Ok(a) => a,
                    Err(e) => return err_response(&rt.store, e),
                };
                let include_shell = val
                    .get("include_shell_html")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let include_diff = val
                    .get("include_shell_diff")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match rt.store.apply_action(action) {
                    Ok(patches) => {
                        let proj = rt.store.drawer.project();
                        let shell_html = if include_shell {
                            render_app_shell_chip(&rt.store).ok()
                        } else {
                            None
                        };
                        let rt_ref = &mut *rt;
                        let shell_diff_json = if include_diff {
                            compute_shell_diff_json(&rt_ref.store, &mut rt_ref.slot_hashes).ok()
                        } else {
                            None
                        };
                        let (http_effects, bridge_commands, sse_url) = drain_effects(&mut rt.store);
                        let session_seen_at_json = take_dirty_session_seen_json(&mut rt.store);
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                projection: Some(proj),
                                ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                                pending_approvals: Some(rt.store.ceo_pending_approval_count()),
                                active_agent_key: Some(rt.store.active_agent_key.clone()),
                                active_project_id: Some(rt.store.active_project_id.clone()),
                                patches,
                                http_effects,
                                bridge_commands,
                                sse_url,
                                shell_html,
                                shell_diff_json,
                                session_seen_at_json,
                                ..WasmUiPayload::default()
                            }.with_route_state(&rt.store),
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "render_shell_diff" => {
                let rt_ref = &mut *rt;
                match compute_shell_diff_json(&rt_ref.store, &mut rt_ref.slot_hashes) {
                Ok(diff_json) => {
                    let proj = rt_ref.store.drawer.project();
                    WasmUiResponse {
                        ok: true,
                        scene: rt_ref.store.scene,
                        form_factor: form_factor_name(proj),
                        payload: WasmUiPayload {
                            projection: Some(proj),
                            ceo_pulse_dot: Some(rt_ref.store.ceo_pulse_dot()),
                            pending_approvals: Some(rt_ref.store.ceo_pending_approval_count()),
                            active_agent_key: Some(rt_ref.store.active_agent_key.clone()),
                            active_project_id: Some(rt_ref.store.active_project_id.clone()),
                            shell_diff_json: Some(diff_json),
                            ..WasmUiPayload::default()
                        }.with_route_state(&rt_ref.store),
                        error: None,
                    }
                }
                Err(err) => err_response(&rt_ref.store, err),
                }
            },
            "render_shell" => match render_app_shell_chip(&rt.store) {
                Ok(html) => {
                    let proj = rt.store.drawer.project();
                    WasmUiResponse {
                        ok: true,
                        scene: rt.store.scene,
                        form_factor: form_factor_name(proj),
                        payload: WasmUiPayload {
                            projection: Some(proj),
                            ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                            html: Some(html),
                            ..WasmUiPayload::default()
                        },
                        error: None,
                    }
                }
                Err(err) => err_response(&rt.store, err),
            },
            "render_surface" => {
                let surface = val
                    .get("surface")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match render_named_surface(&rt.store, &surface) {
                    Ok(html) => {
                        let proj = rt.store.drawer.project();
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                surface: Some(surface),
                                html: Some(html),
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "render_markdown" => {
                let md = val.get("markdown").and_then(Value::as_str).unwrap_or("");
                let html = render_safe_markdown_html(md);
                let proj = rt.store.drawer.project();
                WasmUiResponse {
                    ok: true,
                    scene: rt.store.scene,
                    form_factor: form_factor_name(proj),
                    payload: WasmUiPayload {
                        html: Some(html),
                        ..WasmUiPayload::default()
                    },
                    error: None,
                }
            }
            "normalize_endpoint" => {
                let raw_input = val.get("raw_input").and_then(Value::as_str).unwrap_or("");
                match normalize_daemon_endpoint(raw_input) {
                    Ok(url) => {
                        let profile = classify_endpoint_profile(&url);
                        let proj = rt.store.drawer.project();
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                normalized_url: Some(url),
                                profile: Some(profile),
                                label: Some(profile.label().to_string()),
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "render_icon" => {
                let icon_key = val.get("icon_key").and_then(Value::as_str).unwrap_or("");
                let size_px = val
                    .get("size_px")
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                    .unwrap_or(18);
                let dot = match val.get("dot").and_then(Value::as_str).unwrap_or("none") {
                    "normal" => DotSemantic::Normal,
                    "abnormal" => DotSemantic::Abnormal,
                    _ => DotSemantic::None,
                };
                let row = lookup_icon_by_key(icon_key)
                    .unwrap_or_else(|| lookup_icon_glyph(IconId::AppMark));
                let svg = render_icon_svg(row.id, size_px, dot);
                let proj = rt.store.drawer.project();
                WasmUiResponse {
                    ok: true,
                    scene: rt.store.scene,
                    form_factor: form_factor_name(proj),
                    payload: WasmUiPayload {
                        label: Some(row.label.to_string()),
                        svg: Some(svg),
                        ..WasmUiPayload::default()
                    },
                    error: None,
                }
            }
            other => err_response(&rt.store, format!("unknown command `{other}`")),
        }
    });
    resp.to_json_string()
}

#[no_mangle]
pub extern "C" fn ha_ui_alloc(size: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(size);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` and `cap` must match an allocation previously returned by `ha_ui_alloc(cap)`.
#[no_mangle]
pub unsafe extern "C" fn ha_ui_dealloc(ptr: *mut u8, cap: usize) {
    if !ptr.is_null() && cap > 0 {
        drop(Vec::from_raw_parts(ptr, 0, cap));
    }
}

/// # Safety
/// `ptr` must point to `len` valid UTF-8 bytes inside WASM linear memory.
#[no_mangle]
pub unsafe extern "C" fn ha_ui_dispatch(ptr: *const u8, len: usize) -> usize {
    let slice = if ptr.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    };
    let input = std::str::from_utf8(slice).unwrap_or("{}");
    let out_json = dispatch_ui_command_json(input);
    WASM_CELL.with(|cell| {
        let mut rt = cell.borrow_mut();
        rt.last_output = out_json.into_bytes();
        rt.last_output.len()
    })
}

#[no_mangle]
pub extern "C" fn ha_ui_output_ptr() -> *const u8 {
    WASM_CELL.with(|cell| cell.borrow().last_output.as_ptr())
}

#[no_mangle]
pub extern "C" fn ha_ui_output_len() -> usize {
    WASM_CELL.with(|cell| cell.borrow().last_output.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatches_boot_full_shell_actions_surfaces_live_effects_and_icons_via_json_abi() {
        let boot = dispatch_ui_command_json(
            r#"{"cmd":"boot","viewport_width_px":392,"live_sync":true}"#,
        );
        let boot_v: Value = serde_json::from_str(&boot).unwrap();
        assert_eq!(boot_v["ok"], true);
        assert_eq!(boot_v["scene"], "ceo_origin_home");
        let shell_str = boot_v["payload"]["shellHtml"].as_str().unwrap();
        assert!(shell_str.contains("ha-ui-v2-shell"));
        assert!(!shell_str.contains("RouteCodex V3"));
        assert!(!shell_str.contains("TKT-204"));
        assert!(boot_v["payload"]["httpEffects"].as_array().unwrap().len() >= 10);
        assert_eq!(boot_v["payload"]["sseUrl"], "/api/events");

        let nav =
            dispatch_ui_command_json(r#"{"cmd":"navigate","action_key":"nav.settings.client"}"#);
        let nav_v: Value = serde_json::from_str(&nav).unwrap();
        assert_eq!(nav_v["ok"], true);
        assert_eq!(
            nav_v["payload"]["settingsLayer"],
            "client_connection_and_account"
        );

        let act = dispatch_ui_command_json(
            r#"{"cmd":"dispatch_action","action":{"act":"select_project","project_id":"proj-live-1"},"include_shell_html":true}"#,
        );
        let act_v: Value = serde_json::from_str(&act).unwrap();
        assert_eq!(act_v["ok"], true);
        assert_eq!(act_v["scene"], "project_explicit_session");
        assert_eq!(act_v["payload"]["activeAgentKey"], "proj-live-1:explicit");

        for surf in ["c1", "c2", "c3", "c4", "c5", "c6", "c7"] {
            let s_res = dispatch_ui_command_json(&format!(
                r#"{{"cmd":"render_surface","surface":"{surf}"}}"#
            ));
            let s_v: Value = serde_json::from_str(&s_res).unwrap();
            assert_eq!(s_v["ok"], true, "failed rendering {surf}");
            assert!(!s_v["payload"]["html"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("3b82f6"));
        }

        let ep = dispatch_ui_command_json(
            r#"{"cmd":"normalize_endpoint","raw_input":"100.88.14.22"}"#,
        );
        let ep_v: Value = serde_json::from_str(&ep).unwrap();
        assert_eq!(ep_v["payload"]["profile"], "tailscale");

        let ic = dispatch_ui_command_json(
            r#"{"cmd":"render_icon","icon_key":"tool_bash","size_px":18,"dot":"normal"}"#,
        );
        let ic_v: Value = serde_json::from_str(&ic).unwrap();
        assert_eq!(ic_v["payload"]["label"], "命令执行");
        assert!(ic_v["payload"]["svg"].as_str().unwrap().contains("var(--status-success)"));
    }

    #[test]
    fn render_shell_diff_skips_hidden_mobile_left_and_emits_only_changed_slots() {
        let boot = dispatch_ui_command_json(
            r#"{"cmd":"boot","viewport_width_px":392,"live_sync":false}"#,
        );
        assert!(serde_json::from_str::<Value>(&boot).unwrap()["ok"] == true);

        let d1: Value =
            serde_json::from_str(&dispatch_ui_command_json(r#"{"cmd":"render_shell_diff"}"#))
                .unwrap();
        assert_eq!(d1["ok"], true);
        let obj1 = d1["payload"]["shellDiff"].as_object().unwrap();
        assert!(obj1.contains_key("topHtml"));
        assert!(obj1.contains_key("streamHtml"));
        assert!(obj1.contains_key("composerHtml"));
        assert!(
            !obj1.contains_key("leftHtml"),
            "collapsed mobile sidebar must skip rendering leftHtml"
        );

        let d2: Value =
            serde_json::from_str(&dispatch_ui_command_json(r#"{"cmd":"render_shell_diff"}"#))
                .unwrap();
        let obj2 = d2["payload"]["shellDiff"].as_object().unwrap();
        assert!(obj2.is_empty(), "unchanged shellDiff must be empty");

        let open_left: Value = serde_json::from_str(&dispatch_ui_command_json(
            r#"{"cmd":"dispatch_action","action":{"act":"route","action_key":"nav.left_spaces"},"include_shell_diff":true}"#,
        ))
        .unwrap();
        let obj3 = open_left["payload"]["shellDiff"].as_object().unwrap();
        assert!(
            obj3.contains_key("leftHtml"),
            "opening mobile sidebar must populate leftHtml"
        );
        assert!(!obj3.contains_key("streamHtml"));
        assert!(!obj3.contains_key("topHtml"));

        let draft: Value = serde_json::from_str(&dispatch_ui_command_json(
            r#"{"cmd":"dispatch_action","action":{"act":"composer_input","text":"hello perf"},"include_shell_diff":true}"#,
        ))
        .unwrap();
        let obj4 = draft["payload"]["shellDiff"].as_object().unwrap();
        assert!(!obj4.contains_key("streamHtml"));
        assert!(!obj4.contains_key("topHtml"));
        assert!(!obj4.contains_key("drawerBodyHtml"));
    }

    #[test]
    fn boot_and_dispatch_flush_session_seen_at_on_completed_active_session() {
        let now_ms = 1_798_300_000_000_i64;
        let boot: Value = serde_json::from_str(&dispatch_ui_command_json(&format!(
            r#"{{"cmd":"boot","viewport_width_px":1280,"live_sync":true,"now_ms":{now_ms},"session_seen_at":{{"global:ceo#main":1000}}}}"#
        )))
        .unwrap();
        assert_eq!(boot["ok"], true);
        let select: Value = serde_json::from_str(&dispatch_ui_command_json(&format!(
            r#"{{"cmd":"dispatch_action","now_ms":{now_ms},"action":{{"act":"select_project","project_id":"proj-seen-1"}}}}"#
        )))
        .unwrap();
        assert_eq!(select["ok"], true);
        let seen_obj = select["payload"]["sessionSeenAt"]
            .as_object()
            .expect("select_project must emit sessionSeenAt");
        assert!(seen_obj.contains_key("proj-seen-1:explicit"));
        assert!(seen_obj["proj-seen-1:explicit"].as_i64().unwrap() >= now_ms);
    }
}
