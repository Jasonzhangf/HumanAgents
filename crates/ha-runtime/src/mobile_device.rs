//! Single-owner `KernelRuntime` orchestration for Mobile Device Controlled Security Mode,
//! local `vscreen-server` loopback dispatch (`127.0.0.1:10087`), and remote peer forwarding.
//!
//! Every local and remote call evaluates `MOBILE_CONTROLLED_SECURITY_TABLE` and
//! `VSCREEN_CONFLICT_POLICY_TABLE` from `ha_operators::mobile_device_op` BEFORE touching
//! port 10087 or forwarding to a peer.

use crate::KernelRuntime;
use ha_operators::android_storage_policy_op::resolve_android_export_plan;
use ha_operators::mobile_device_op::{
    classify_a11y_action, classify_sensitive_package, detect_vscreen_conflict_state,
    evaluate_mobile_security, evaluate_vscreen_conflict, normalize_a11y_action_params,
    normalize_vscreen_action_params, resolve_a11y_global_action_value,
    resolve_android_search_engine, resolve_clamped_param_from_table,
    validate_mobile_device_security_config, vscreen_request_json, MobileActionClass,
    MobileDeviceSecurityConfig, MobilePolicyDecision, MobileSecurityVerdict,
    VScreenConflictVerdict, VScreenHttpRequest, A11Y_ACTION_DEFAULTS_TABLE,
    ANDROID_BRIDGE_DEFAULT_LOOPBACK_URL, ANDROID_BRIDGE_TOKEN_FILENAME,
    ANDROID_BRIDGE_TOKEN_HEADER, MOBILE_DEVICE_SECURITY_FILENAME, VSCREEN_DEFAULT_LOOPBACK_URL,
    VSCREEN_DEFAULT_TIMEOUT_MS, VSCREEN_HEADER_CLUSTER_SECRET, VSCREEN_TOKEN_FILENAME,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn device_security_path(data_root: &std::path::Path) -> PathBuf {
    data_root.join(MOBILE_DEVICE_SECURITY_FILENAME)
}

fn vscreen_token_path(data_root: &std::path::Path) -> PathBuf {
    data_root.join(VSCREEN_TOKEN_FILENAME)
}

fn normalize_target_device<'a>(
    raw: Option<&'a str>,
    local_node_id: &str,
) -> Option<&'a str> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty())?;
    if trimmed.eq_ignore_ascii_case("local")
        || trimmed.eq_ignore_ascii_case("self")
        || trimmed == local_node_id
    {
        None
    } else {
        Some(trimmed)
    }
}

fn verdict_to_blocked_response(
    sec: &MobileSecurityVerdict,
    conflict: Option<&VScreenConflictVerdict>,
    display_id: Option<u64>,
    package_name: Option<&str>,
    display0_package: Option<&str>,
) -> (u16, Value) {
    if !sec.allowed {
        let status = if sec.decision == MobilePolicyDecision::Deny {
            403
        } else {
            200
        };
        let mut payload = json!({
            "ok": false,
            "decision": sec.decision.as_str(),
            "reason": sec.reason,
            "blockedReason": sec.reason,
            "requiresHuman": sec.requires_human,
            "pipIndicator": sec.pip_indicator,
            "packageClass": sec.package_class.as_str(),
            "conflictPaused": false,
            "error": sec.reason,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(id) = display_id {
                obj.insert("displayId".into(), json!(id));
            }
            if let Some(pkg) = package_name.filter(|s| !s.is_empty()) {
                obj.insert("packageName".into(), json!(pkg));
            }
            if let Some(d0) = display0_package.filter(|s| !s.is_empty()) {
                obj.insert("display0Package".into(), json!(d0));
            }
        }
        return (status, payload);
    }

    let c = conflict.expect("conflict verdict required when sec.allowed is true");
    let mut payload = json!({
        "ok": false,
        "decision": c.decision.as_str(),
        "reason": c.reason,
        "blockedReason": c.reason,
        "conflictPaused": c.conflict_paused,
        "requiresHuman": false,
        "notifyUser": c.notify_user,
        "pipIndicator": sec.pip_indicator,
        "error": c.reason,
    });
    if let Some(obj) = payload.as_object_mut() {
        if let Some(id) = display_id {
            obj.insert("displayId".into(), json!(id));
        }
        if let Some(pkg) = package_name.filter(|s| !s.is_empty()) {
            obj.insert("packageName".into(), json!(pkg));
        }
        if let Some(d0) = display0_package.filter(|s| !s.is_empty()) {
            obj.insert("display0Package".into(), json!(d0));
        }
    }
    (200, payload)
}

fn enrich_vscreen_ok_payload(
    mut val: Value,
    sec: &MobileSecurityVerdict,
    target_device: Option<&str>,
) -> Value {
    if let Some(obj) = val.as_object_mut() {
        obj.entry("decision".to_string())
            .or_insert_with(|| json!(sec.decision.as_str()));
        obj.entry("pipIndicator".to_string())
            .or_insert_with(|| json!(sec.pip_indicator));
        obj.entry("requiresHuman".to_string())
            .or_insert_with(|| json!(sec.requires_human));
        if obj.get("conflictPaused").and_then(Value::as_bool) == Some(true) {
            obj.insert("ok".into(), json!(false));
            let fallback_reason = obj
                .get("error")
                .cloned()
                .unwrap_or_else(|| json!("display0_same_package_conflict"));
            obj.entry("blockedReason".to_string())
                .or_insert(fallback_reason);
            obj.insert(
                "decision".into(),
                json!(MobilePolicyDecision::PauseNotify.as_str()),
            );
        }
        if let Some(target) = target_device {
            obj.insert("targetDevice".into(), json!(target));
        }
    }
    val
}

fn strip_target_device_field(mut body: Value) -> Value {
    if let Some(obj) = body.as_object_mut() {
        obj.remove("targetDevice");
    }
    body
}

fn map_android_keycode_to_global_action(raw: &Value) -> Option<&'static str> {
    resolve_a11y_global_action_value(raw).ok()
}

fn is_power_or_sleep_key(raw: &Value) -> bool {
    matches!(
        resolve_a11y_global_action_value(raw).ok(),
        Some("power_dialog" | "lock_screen")
    )
}

fn extract_display_package_from_health(
    health: &Value,
    display_id: Option<u64>,
) -> (Option<String>, Option<String>, Option<String>, bool) {
    let display0 = health
        .get("display0Package")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let user_takeover = health
        .get("userTakeoverActive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let display_item = display_id.and_then(|id| {
        health
            .get("displays")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|item| {
                    item.get("displayId").and_then(Value::as_u64) == Some(id)
                })
            })
    });
    let target_pkg = display_item
        .and_then(|item| item.get("packageName").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let target_act = display_item
        .and_then(|item| {
            item.get("activity")
                .or_else(|| item.get("foregroundActivity"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    (display0, target_pkg, target_act, user_takeover)
}

impl KernelRuntime {
    pub fn load_mobile_device_security_config(&self) -> Result<MobileDeviceSecurityConfig, String> {
        let path = device_security_path(&self.config.data_root);
        match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<MobileDeviceSecurityConfig>(&raw)
                .map_err(|e| format!("failed to parse {}: {e}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(MobileDeviceSecurityConfig::default())
            }
            Err(err) => Err(format!("failed to read {}: {err}", path.display())),
        }
    }

    pub fn get_mobile_device_security(&self) -> Result<Value, String> {
        let path = device_security_path(&self.config.data_root);
        let config = self.load_mobile_device_security_config()?;
        let defaults = MobileDeviceSecurityConfig::default();
        Ok(json!({
            "ok": true,
            "policyPath": path.display().to_string(),
            "config": config,
            "defaults": defaults,
        }))
    }

    pub fn put_mobile_device_security(
        &self,
        cfg: MobileDeviceSecurityConfig,
    ) -> Result<Value, String> {
        let validated = validate_mobile_device_security_config(&cfg)?;
        let path = device_security_path(&self.config.data_root);
        let body = serde_json::to_string_pretty(&validated)
            .map_err(|e| format!("failed to serialize mobile device security config: {e}"))?;
        ha_types::atomic_write_str(&path, &body)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        self.broadcast_update(
            "android.device_security.updated",
            json!({ "config": validated }),
        );
        Ok(json!({
            "ok": true,
            "policyPath": path.display().to_string(),
            "config": validated,
        }))
    }

    pub(crate) fn read_vscreen_token(&self) -> Option<String> {
        let path = vscreen_token_path(&self.config.data_root);
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
    }

    async fn fetch_local_vscreen_health(&self, loopback_base: &str) -> Result<(u16, Value), String> {
        vscreen_request_json(
            &self.client,
            &VScreenHttpRequest {
                base_url: loopback_base,
                method: reqwest::Method::GET,
                path: "/vscreen/health",
                token: None,
                cluster_secret: None,
                bearer_token: None,
                source_node_id: None,
                body: None,
                timeout_ms: 4_000,
            },
        )
        .await
    }

    async fn forward_vscreen_to_remote_peer(
        self: &Arc<Self>,
        target_device: &str,
        method: reqwest::Method,
        api_path: &str,
        query: Option<&str>,
        body: Option<&Value>,
    ) -> (u16, Value) {
        let cluster_secret = self.resolve_cluster_secret();
        let standalone_bearer = self.load_standalone_zterm_auth().map(|a| a.access_token);
        let local_node_id = self.local_node_id();

        if target_device.starts_with("http://") || target_device.starts_with("https://") {
            let full_path = match query.filter(|q| !q.is_empty()) {
                Some(q) => format!("{api_path}?{q}"),
                None => api_path.to_string(),
            };
            let cleaned_body = body.cloned().map(strip_target_device_field);
            return match vscreen_request_json(
                &self.client,
                &VScreenHttpRequest {
                    base_url: target_device,
                    method,
                    path: &full_path,
                    token: None,
                    cluster_secret: cluster_secret.as_deref(),
                    bearer_token: standalone_bearer.as_deref(),
                    source_node_id: Some(&local_node_id),
                    body: cleaned_body.as_ref(),
                    timeout_ms: VSCREEN_DEFAULT_TIMEOUT_MS,
                },
            )
            .await
            {
                Ok((status, val)) => (status, val),
                Err(err) => (
                    502,
                    json!({
                        "ok": false,
                        "targetDevice": target_device,
                        "error": err,
                    }),
                ),
            };
        }

        let mut headers = BTreeMap::new();
        headers.insert("content-type".to_string(), "application/json".to_string());
        headers.insert("x-ha-node-id".to_string(), local_node_id);
        if let Some(bearer) = standalone_bearer {
            headers.insert("authorization".to_string(), format!("Bearer {bearer}"));
        }
        if let Some(secret) = cluster_secret {
            headers.insert(VSCREEN_HEADER_CLUSTER_SECRET.to_ascii_lowercase(), secret);
        }
        let body_bytes = match body.cloned().map(strip_target_device_field) {
            Some(v) => match serde_json::to_vec(&v) {
                Ok(b) => b,
                Err(e) => {
                    return (
                        400,
                        json!({ "ok": false, "error": format!("invalid vscreen body: {e}") }),
                    );
                }
            },
            None => Vec::new(),
        };
        match self
            .execute_routed_node_http(
                target_device,
                method.as_str(),
                api_path,
                query,
                &headers,
                &body_bytes,
                0,
            )
            .await
        {
            Ok(routed) => {
                let text = String::from_utf8_lossy(&routed.body);
                let val = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| {
                    json!({
                        "ok": (200..300).contains(&routed.status),
                        "error": text.trim(),
                    })
                });
                (routed.status, val)
            }
            Err(err) => (
                502,
                json!({
                    "ok": false,
                    "targetDevice": target_device,
                    "error": err,
                }),
            ),
        }
    }

    fn evaluate_security_for_action(
        &self,
        action: MobileActionClass,
        package_name: Option<&str>,
        activity: Option<&str>,
        is_remote_caller: bool,
        human_confirmed: bool,
    ) -> Result<(MobileDeviceSecurityConfig, MobileSecurityVerdict), (u16, Value)> {
        let cfg = self.load_mobile_device_security_config().map_err(|e| {
            (
                500,
                json!({
                    "ok": false,
                    "decision": MobilePolicyDecision::Deny.as_str(),
                    "error": e,
                }),
            )
        })?;
        let pkg_class =
            classify_sensitive_package(package_name, activity, &cfg.extra_blocked_packages);
        let verdict = evaluate_mobile_security(
            cfg.security_mode,
            action,
            pkg_class,
            is_remote_caller,
            cfg.allow_remote_control,
            human_confirmed,
        );
        Ok((cfg, verdict))
    }

    pub async fn vscreen_status(
        self: &Arc<Self>,
        target_device: Option<&str>,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        self.vscreen_status_with_base(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            target_device,
            is_remote_caller,
        )
        .await
    }

    pub(crate) async fn vscreen_status_with_base(
        self: &Arc<Self>,
        loopback_base: &str,
        target_device: Option<&str>,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        let local_node_id = self.local_node_id();
        let remote_target = normalize_target_device(target_device, &local_node_id);
        let (cfg, sec) = match self.evaluate_security_for_action(
            MobileActionClass::ReadStatus,
            None,
            None,
            remote_target.is_none() && is_remote_caller,
            false,
        ) {
            Ok(pair) => pair,
            Err(resp) => return resp,
        };
        if !sec.allowed {
            return verdict_to_blocked_response(&sec, None, None, None, None);
        }

        // Desktop hosts have no local vscreen server; probing 127.0.0.1:10087 there only yields a
        // loopback connection error banner in the UI. Report an unsupported status instead.
        if !cfg!(target_os = "android")
            && remote_target.is_none()
            && loopback_base == VSCREEN_DEFAULT_LOOPBACK_URL
        {
            return (
                200,
                json!({
                    "ok": true,
                    "supported": false,
                    "platform": "desktop",
                    "channel": "inactive",
                    "displays": [],
                    "securityMode": cfg.security_mode.as_str(),
                    "allowRemoteControl": cfg.allow_remote_control,
                    "preferredChannel": cfg.preferred_channel,
                    "tokenConfigured": self.read_vscreen_token().is_some(),
                }),
            );
        }

        if let Some(target) = remote_target {
            let (status, mut val) = self
                .forward_vscreen_to_remote_peer(
                    target,
                    reqwest::Method::GET,
                    "/api/vscreen/status",
                    None,
                    None,
                )
                .await;
            if let Some(obj) = val.as_object_mut() {
                obj.insert("targetDevice".into(), json!(target));
            }
            return (status, val);
        }

        match self.fetch_local_vscreen_health(loopback_base).await {
            Ok((status, health)) if (200..300).contains(&status) => {
                let channel = health
                    .get("mode")
                    .or_else(|| health.get("channel"))
                    .and_then(Value::as_str)
                    .unwrap_or("shizuku_adb");
                let displays = health
                    .get("displays")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let display0 = health
                    .get("display0Package")
                    .cloned()
                    .unwrap_or(Value::Null);
                (
                    200,
                    json!({
                        "ok": health.get("ok").and_then(Value::as_bool).unwrap_or(true),
                        "channel": channel,
                        "pid": health.get("pid").cloned().unwrap_or(Value::Null),
                        "uid": health.get("uid").cloned().unwrap_or(Value::Null),
                        "displays": displays,
                        "display0Package": display0,
                        "conflictPaused": false,
                        "securityMode": cfg.security_mode.as_str(),
                        "allowRemoteControl": cfg.allow_remote_control,
                        "preferredChannel": cfg.preferred_channel,
                        "tokenConfigured": self.read_vscreen_token().is_some(),
                    }),
                )
            }
            Ok((status, body)) => (
                200,
                json!({
                    "ok": false,
                    "channel": "inactive",
                    "displays": [],
                    "securityMode": cfg.security_mode.as_str(),
                    "allowRemoteControl": cfg.allow_remote_control,
                    "preferredChannel": cfg.preferred_channel,
                    "tokenConfigured": self.read_vscreen_token().is_some(),
                    "error": body.get("error").and_then(Value::as_str).unwrap_or("vscreen health returned non-2xx"),
                    "upstreamStatus": status,
                }),
            ),
            Err(err) => (
                200,
                json!({
                    "ok": false,
                    "channel": "inactive",
                    "displays": [],
                    "securityMode": cfg.security_mode.as_str(),
                    "allowRemoteControl": cfg.allow_remote_control,
                    "preferredChannel": cfg.preferred_channel,
                    "tokenConfigured": self.read_vscreen_token().is_some(),
                    "error": err,
                }),
            ),
        }
    }

    pub async fn vscreen_create(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        self.vscreen_dispatch_mut_or_observe(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            MobileActionClass::VScreenCreate,
            "/api/vscreen/create",
            "/vscreen/create",
            body,
            is_remote_caller,
        )
        .await
    }

    pub async fn vscreen_destroy(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        self.vscreen_dispatch_mut_or_observe(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            MobileActionClass::VScreenDestroy,
            "/api/vscreen/destroy",
            "/vscreen/destroy",
            body,
            is_remote_caller,
        )
        .await
    }

    pub async fn vscreen_launch_app(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        self.vscreen_dispatch_mut_or_observe(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            MobileActionClass::VScreenLaunch,
            "/api/vscreen/launch",
            "/vscreen/launch_app",
            body,
            is_remote_caller,
        )
        .await
    }

    pub async fn vscreen_observe(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        let include_screenshot = body
            .get("includeScreenshot")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let action = if include_screenshot {
            MobileActionClass::ObserveScreenshot
        } else {
            MobileActionClass::ObserveTree
        };
        self.vscreen_dispatch_mut_or_observe(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            action,
            "/api/vscreen/observe",
            "/vscreen/observe",
            body,
            is_remote_caller,
        )
        .await
    }

    pub async fn vscreen_act(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        self.vscreen_dispatch_mut_or_observe(
            VSCREEN_DEFAULT_LOOPBACK_URL,
            MobileActionClass::VScreenAct,
            "/api/vscreen/act",
            "/vscreen/act",
            body,
            is_remote_caller,
        )
        .await
    }

    pub(crate) async fn vscreen_dispatch_mut_or_observe(
        self: &Arc<Self>,
        loopback_base: &str,
        action: MobileActionClass,
        peer_api_path: &str,
        loopback_path: &str,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        let local_node_id = self.local_node_id();
        let target_raw = body.get("targetDevice").and_then(Value::as_str);
        let remote_target = normalize_target_device(target_raw, &local_node_id).map(ToString::to_string);
        let display_id = body.get("displayId").and_then(Value::as_u64);
        let mut package_name = body
            .get("packageName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut activity = body
            .get("activity")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let human_confirmed = body
            .get("humanConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut user_takeover_active = body
            .get("userTakeoverActive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut display0_package = body
            .get("display0Package")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Local preflight: fetch live Display 0, target display package/activity, and authoritative
        // userTakeoverActive before PDP + conflict checks (never trust caller's false flag).
        if remote_target.is_none()
            && matches!(
                action,
                MobileActionClass::VScreenLaunch
                    | MobileActionClass::VScreenAct
                    | MobileActionClass::ObserveTree
                    | MobileActionClass::ObserveScreenshot
            )
        {
            if let Ok((st, health)) = self.fetch_local_vscreen_health(loopback_base).await {
                if (200..300).contains(&st) {
                    let (d0, target_pkg, target_act, live_takeover) =
                        extract_display_package_from_health(&health, display_id);
                    if display0_package.is_none() {
                        display0_package = d0;
                    }
                    if package_name.is_none() {
                        package_name = target_pkg;
                    }
                    if activity.is_none() {
                        activity = target_act;
                    }
                    user_takeover_active = user_takeover_active || live_takeover;
                }
            }
            if !user_takeover_active {
                let (bst, bhealth) = self
                    .call_android_bridge(reqwest::Method::GET, "/health", None, 2_000)
                    .await;
                if (200..300).contains(&bst)
                    && bhealth
                        .get("userTakeoverActive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                {
                    user_takeover_active = true;
                }
            }
        }

        // Step 1: PDP security table (always runs BEFORE any loopback or remote network call).
        let (_cfg, sec) = match self.evaluate_security_for_action(
            action,
            package_name.as_deref(),
            activity.as_deref(),
            remote_target.is_none() && is_remote_caller,
            human_confirmed,
        ) {
            Ok(pair) => pair,
            Err(resp) => return resp,
        };
        if !sec.allowed {
            return verdict_to_blocked_response(
                &sec,
                None,
                display_id,
                package_name.as_deref(),
                display0_package.as_deref(),
            );
        }

        // Step 2: Conflict policy table (pauses mutating ops on Display 0 same-package or takeover).
        let conflict_state = detect_vscreen_conflict_state(
            display0_package.as_deref(),
            package_name.as_deref(),
            user_takeover_active,
        );
        let conflict = evaluate_vscreen_conflict(conflict_state, action);
        if !conflict.should_proceed {
            return verdict_to_blocked_response(
                &sec,
                Some(&conflict),
                display_id,
                package_name.as_deref(),
                display0_package.as_deref(),
            );
        }

        // Step 3: Remote peer forwarding (when targetDevice is a non-local peer URL or nodeId).
        if let Some(target) = remote_target {
            let (status, val) = self
                .forward_vscreen_to_remote_peer(
                    &target,
                    reqwest::Method::POST,
                    peer_api_path,
                    None,
                    Some(&body),
                )
                .await;
            return (status, enrich_vscreen_ok_payload(val, &sec, Some(&target)));
        }

        // Step 4: Normalize action defaults/clamps via mobile_device_op tables (Fail-Closed).
        let stripped_body = strip_target_device_field(body);
        let forward_body = match normalize_vscreen_action_params(action, &stripped_body) {
            Ok(v) => v,
            Err(err) => {
                return (
                    400,
                    json!({
                        "ok": false,
                        "blockedReason": "invalid_vscreen_params",
                        "error": err,
                    }),
                );
            }
        };
        // Display 0 routes directly to Accessibility bridge (avoiding invalid_display_id
        // on VScreenServer); otherwise call local vscreen-server (127.0.0.1:10087) with token.
        if display_id == Some(0) {
            if let Some(fb) = self
                .try_display0_a11y_fallback(action, &forward_body, is_remote_caller)
                .await
            {
                return fb;
            }
        }
        let is_display0 = display_id.is_none() || display_id == Some(0);
        let Some(token) = self.read_vscreen_token() else {
            if is_display0 {
                if let Some(fb) = self
                    .try_display0_a11y_fallback(action, &forward_body, is_remote_caller)
                    .await
                {
                    return fb;
                }
            }
            return (
                503,
                json!({
                    "ok": false,
                    "blockedReason": "vscreen_token_missing",
                    "error": format!(
                        "missing local vscreen token at {}",
                        vscreen_token_path(&self.config.data_root).display()
                    ),
                }),
            );
        };
        match vscreen_request_json(
            &self.client,
            &VScreenHttpRequest {
                base_url: loopback_base,
                method: reqwest::Method::POST,
                path: loopback_path,
                token: Some(&token),
                cluster_secret: None,
                bearer_token: None,
                source_node_id: None,
                body: Some(&forward_body),
                timeout_ms: VSCREEN_DEFAULT_TIMEOUT_MS,
            },
        )
        .await
        {
            Ok((status, val)) => (status, enrich_vscreen_ok_payload(val, &sec, None)),
            Err(err) => {
                // Display 0 fallback: when local VScreen server (10087) is unreachable and target
                // display is unset or Display 0, route cleanly through Accessibility bridge (10088).
                if is_display0 {
                    if let Some(fb) = self
                        .try_display0_a11y_fallback(action, &forward_body, is_remote_caller)
                        .await
                    {
                        return fb;
                    }
                }
                (502, json!({ "ok": false, "error": err }))
            }
        }
    }

    async fn try_display0_a11y_fallback(
        self: &Arc<Self>,
        action: MobileActionClass,
        forward_body: &Value,
        is_remote_caller: bool,
    ) -> Option<(u16, Value)> {
        let copy_common_fields = |dst: &mut serde_json::Map<String, Value>| {
            for key in ["packageName", "activity", "humanConfirmed"] {
                if !dst.contains_key(key) {
                    if let Some(val) = forward_body.get(key) {
                        let is_empty_str = val.as_str().is_some_and(|s| s.trim().is_empty());
                        if !val.is_null() && !is_empty_str {
                            dst.insert(key.to_string(), val.clone());
                        }
                    }
                }
            }
        };

        let want_tree = forward_body
            .get("includeTree")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let want_shot = forward_body
            .get("includeScreenshot")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if matches!(
            action,
            MobileActionClass::ObserveTree | MobileActionClass::ObserveScreenshot
        ) && want_tree
            && want_shot
        {
            let mut tree_payload = json!({ "action": "observe_tree" });
            if let Some(obj) = tree_payload.as_object_mut() {
                copy_common_fields(obj);
            }
            let (t_st, mut t_val) = self
                .android_a11y_action(tree_payload, is_remote_caller)
                .await;
            if t_st >= 500 {
                return None;
            }
            if !(200..300).contains(&t_st) || t_val.get("ok").and_then(Value::as_bool) == Some(false)
            {
                if let Some(obj) = t_val.as_object_mut() {
                    obj.entry("channel".to_string())
                        .or_insert_with(|| json!("accessibility_fallback"));
                }
                return Some((t_st, t_val));
            }
            let mut shot_payload = json!({ "action": "screenshot" });
            if let Some(obj) = shot_payload.as_object_mut() {
                copy_common_fields(obj);
                if let Some(mw) = forward_body.get("maxWidth").filter(|v| !v.is_null()) {
                    obj.insert("maxWidth".to_string(), mw.clone());
                }
                if let Some(q) = forward_body.get("quality").filter(|v| !v.is_null()) {
                    obj.insert("quality".to_string(), q.clone());
                }
            }
            let (s_st, s_val) = self
                .android_a11y_action(shot_payload, is_remote_caller)
                .await;
            if let Some(dst) = t_val.as_object_mut() {
                dst.entry("channel".to_string())
                    .or_insert_with(|| json!("accessibility_fallback"));
                if (200..300).contains(&s_st)
                    && s_val.get("ok").and_then(Value::as_bool) != Some(false)
                {
                    if let Some(src) = s_val.as_object() {
                        for k in ["screenshotJpegBase64", "dataBase64", "width", "height", "mimeType"]
                        {
                            if let Some(v) = src.get(k) {
                                dst.insert(k.to_string(), v.clone());
                            }
                        }
                    }
                } else {
                    dst.insert("screenshotError".to_string(), s_val);
                }
            }
            return Some((t_st, t_val));
        }

        let mut a11y_payload = map_vscreen_to_a11y_payload(action, forward_body)?;
        if let Some(obj) = a11y_payload.as_object_mut() {
            copy_common_fields(obj);
        }
        // Route through `android_a11y_action` so Display 0 foreground-package lookup and
        // `global_action: lock_screen` hard-deny run identically to direct A11y calls.
        let (fb_status, mut fb_val) = self
            .android_a11y_action(a11y_payload, is_remote_caller)
            .await;
        if fb_status >= 500 {
            return None;
        }
        if let Some(obj) = fb_val.as_object_mut() {
            obj.entry("channel".to_string())
                .or_insert_with(|| json!("accessibility_fallback"));
        }
        Some((fb_status, fb_val))
    }

    fn android_bridge_base_url() -> String {
        std::env::var("HA_ANDROID_BRIDGE_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .unwrap_or_else(|| ANDROID_BRIDGE_DEFAULT_LOOPBACK_URL.to_string())
    }

    fn read_android_bridge_token(&self) -> Option<String> {
        let p = self.config.data_root.join(ANDROID_BRIDGE_TOKEN_FILENAME);
        let raw = std::fs::read_to_string(p).ok()?;
        let t = raw.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    }

    pub(crate) async fn call_android_bridge(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        timeout_ms: u64,
    ) -> (u16, Value) {
        let base_url = Self::android_bridge_base_url();
        self.call_android_bridge_at(&base_url, method, path, body, timeout_ms)
            .await
    }

    pub(crate) async fn call_android_bridge_at(
        &self,
        base_url: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        timeout_ms: u64,
    ) -> (u16, Value) {
        let Some(token) = self.read_android_bridge_token() else {
            return (
                503,
                json!({
                    "ok": false,
                    "blockedReason": "android_bridge_token_missing",
                    "error": format!(
                        "missing android bridge token at {}",
                        self.config.data_root.join(ANDROID_BRIDGE_TOKEN_FILENAME).display()
                    ),
                }),
            );
        };
        let url = format!("{base_url}{path}");
        let mut req = self
            .client
            .request(method, &url)
            .timeout(std::time::Duration::from_millis(timeout_ms.max(1_000)))
            .header(ANDROID_BRIDGE_TOKEN_HEADER, token);
        if let Some(payload) = body {
            req = req.json(payload);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let raw = resp.text().await.unwrap_or_default();
                let val = serde_json::from_str::<Value>(&raw)
                    .unwrap_or_else(|_| json!({ "ok": (200..300).contains(&status), "raw": raw }));
                (status, val)
            }
            Err(err) => (
                502,
                json!({
                    "ok": false,
                    "blockedReason": "android_bridge_unreachable",
                    "error": format!("android bridge {path} unreachable: {err}"),
                }),
            ),
        }
    }

    pub async fn android_a11y_status(&self) -> (u16, Value) {
        let base_url = Self::android_bridge_base_url();
        self.android_a11y_status_at(&base_url).await
    }

    pub(crate) async fn android_a11y_status_at(&self, base_url: &str) -> (u16, Value) {
        self.call_android_bridge_at(base_url, reqwest::Method::GET, "/a11y/status", None, 6_000)
            .await
    }

    pub async fn android_a11y_action(
        self: &Arc<Self>,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        let base_url = Self::android_bridge_base_url();
        self.android_a11y_action_with_bridge_url(&base_url, body, is_remote_caller)
            .await
    }

    pub(crate) async fn android_a11y_action_with_bridge_url(
        self: &Arc<Self>,
        bridge_url: &str,
        body: Value,
        is_remote_caller: bool,
    ) -> (u16, Value) {
        let raw_action = body
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let action_class = match classify_a11y_action(raw_action) {
            Ok(c) => c,
            Err(err) => {
                return (
                    400,
                    json!({
                        "ok": false,
                        "blockedReason": "unsupported_a11y_action",
                        "error": err,
                    }),
                );
            }
        };

        let mut package_name = body
            .get("packageName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut activity = body
            .get("activity")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let human_confirmed = body
            .get("humanConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut user_takeover_active = body
            .get("userTakeoverActive")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // Always fetch authoritative foreground package/activity and takeover state from bridge
        // (including ObserveTree / ObserveScreenshot so banking/payment screens cannot be scraped).
        let (st, info) = self.android_a11y_status_at(bridge_url).await;
        if (200..300).contains(&st) {
            if package_name.is_none() {
                package_name = info
                    .get("foregroundPackage")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if activity.is_none() {
                activity = info
                    .get("foregroundActivity")
                    .or_else(|| info.get("activity"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if info
                .get("userTakeoverActive")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                user_takeover_active = true;
            }
        }
        if !user_takeover_active {
            let (hst, hval) = self
                .call_android_bridge_at(bridge_url, reqwest::Method::GET, "/health", None, 2_000)
                .await;
            if (200..300).contains(&hst)
                && hval
                    .get("userTakeoverActive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                user_takeover_active = true;
            }
        }

        // Check globalAction / key / keycode for lock_screen (always hard-deny) and
        // KEYCODE_POWER (26) / KEYCODE_SLEEP (223) (require explicit humanConfirmed).
        let global_key_val = body
            .get("globalAction")
            .or_else(|| body.get("key"))
            .or_else(|| body.get("keycode"));
        if matches!(
            raw_action.to_ascii_lowercase().as_str(),
            "global_action" | "keyevent"
        ) {
            if let Some(kv) = global_key_val {
                if is_power_or_sleep_key(kv) && !human_confirmed {
                    return (
                        403,
                        json!({
                            "ok": false,
                            "decision": MobilePolicyDecision::Deny.as_str(),
                            "reason": "power_or_sleep_requires_confirmation",
                            "blockedReason": "power_or_sleep_requires_confirmation",
                            "requiresHuman": true,
                            "conflictPaused": false,
                            "error": "KEYCODE_POWER (26) / KEYCODE_SLEEP (223) requires humanConfirmed=true",
                        }),
                    );
                }
            }
        }
        let is_lock_screen = matches!(
            raw_action.to_ascii_lowercase().as_str(),
            "global_action" | "keyevent"
        ) && global_key_val.is_some_and(|kv| {
            map_android_keycode_to_global_action(kv) == Some("lock_screen")
                || kv
                    .as_str()
                    .is_some_and(|g| g.trim().eq_ignore_ascii_case("lock_screen"))
        });
        let effective_activity = if is_lock_screen {
            Some("com.android.lockscreen.GlobalLock".to_string())
        } else {
            activity
        };

        let (_cfg, sec) = match self.evaluate_security_for_action(
            action_class,
            package_name.as_deref(),
            effective_activity.as_deref(),
            is_remote_caller,
            human_confirmed,
        ) {
            Ok(pair) => pair,
            Err(resp) => return resp,
        };
        if !sec.allowed {
            return verdict_to_blocked_response(
                &sec,
                None,
                Some(0),
                package_name.as_deref(),
                package_name.as_deref(),
            );
        }

        let conflict_state = detect_vscreen_conflict_state(
            package_name.as_deref(),
            package_name.as_deref(),
            user_takeover_active,
        );
        if user_takeover_active {
            let conflict = evaluate_vscreen_conflict(conflict_state, action_class);
            if !conflict.should_proceed {
                return verdict_to_blocked_response(
                    &sec,
                    Some(&conflict),
                    Some(0),
                    package_name.as_deref(),
                    package_name.as_deref(),
                );
            }
        }

        // Normalize action defaults/clamps and globalAction alias via mobile_device_op tables.
        let normalized_body = match normalize_a11y_action_params(raw_action, &body) {
            Ok(v) => v,
            Err(err) => {
                return (
                    400,
                    json!({
                        "ok": false,
                        "blockedReason": "invalid_a11y_params",
                        "error": err,
                    }),
                );
            }
        };

        // `wait_for_package` polling is owned by the Rust kernel (async loop against single-shot
        // GET /a11y/status) so Android AccessibilityService stays a single-shot atomic executor.
        if raw_action.eq_ignore_ascii_case("wait_for_package") {
            let target_pkg = normalized_body
                .get("packageName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if target_pkg.is_empty() {
                return (
                    400,
                    json!({ "ok": false, "error": "packageName required" }),
                );
            }
            let timeout_ms = resolve_clamped_param_from_table(
                A11Y_ACTION_DEFAULTS_TABLE,
                "wait_for_package",
                "timeoutMs",
                normalized_body.get("timeoutMs"),
            )
            .unwrap_or(8_000);
            let poll_ms = resolve_clamped_param_from_table(
                A11Y_ACTION_DEFAULTS_TABLE,
                "wait_for_package",
                "pollIntervalMs",
                normalized_body.get("pollIntervalMs"),
            )
            .unwrap_or(150);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
            let mut last_pkg = String::new();
            let mut last_act = String::new();
            loop {
                let (pst, pinfo) = self.android_a11y_status_at(bridge_url).await;
                if (200..300).contains(&pst) {
                    last_pkg = pinfo
                        .get("foregroundPackage")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    last_act = pinfo
                        .get("foregroundActivity")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if last_pkg.eq_ignore_ascii_case(&target_pkg) {
                        return (
                            200,
                            enrich_vscreen_ok_payload(
                                json!({
                                    "ok": true,
                                    "foregroundPackage": last_pkg,
                                    "foregroundActivity": last_act,
                                }),
                                &sec,
                                None,
                            ),
                        );
                    }
                }
                if std::time::Instant::now() >= deadline {
                    return (
                        200,
                        json!({
                            "ok": false,
                            "error": format!("Timed out waiting for {target_pkg} (current={last_pkg})"),
                            "foregroundPackage": last_pkg,
                            "foregroundActivity": last_act,
                        }),
                    );
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                tokio::time::sleep(remaining.min(std::time::Duration::from_millis(poll_ms))).await;
            }
        }

        let (mut status, mut val) = self
            .call_android_bridge_at(
                bridge_url,
                reqwest::Method::POST,
                "/a11y/action",
                Some(&normalized_body),
                15_000,
            )
            .await;
        // Ensure password-field / FLAG_SECURE protection errors are propagated cleanly as 403.
        let blocked_reason = val
            .get("blockedReason")
            .or_else(|| val.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if blocked_reason.contains("password_field")
            || blocked_reason.contains("flag_secure")
            || blocked_reason.contains("secure_window")
        {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("ok".to_string(), json!(false));
                obj.entry("decision".to_string())
                    .or_insert_with(|| json!(MobilePolicyDecision::Deny.as_str()));
            }
            if (200..300).contains(&status) {
                status = 403;
            }
        }
        (status, enrich_vscreen_ok_payload(val, &sec, None))
    }

    pub async fn android_list_apps(&self) -> (u16, Value) {
        self.call_android_bridge(reqwest::Method::GET, "/device/apps", None, 10_000)
            .await
    }

    pub fn android_export_plan(&self, file_name: &str, category: &str) -> (u16, Value) {
        match resolve_android_export_plan(file_name, category) {
            Ok(plan) => (
                200,
                json!({
                    "ok": true,
                    "category": plan.category,
                    "relativeDir": plan.relative_dir,
                    "sanitizedName": plan.sanitized_name,
                }),
            ),
            Err(err) => (
                400,
                json!({
                    "ok": false,
                    "blockedReason": "invalid_export_plan",
                    "error": err,
                }),
            ),
        }
    }

    pub async fn android_export_visible(&self, body: &Value) -> (u16, Value) {
        let file_name = body
            .get("fileName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let category = body
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("download");
        let plan = match resolve_android_export_plan(file_name, category) {
            Ok(p) => p,
            Err(err) => {
                return (
                    400,
                    json!({
                        "ok": false,
                        "blockedReason": "invalid_export_plan",
                        "error": err,
                    }),
                );
            }
        };
        let mut enriched = body.clone();
        if let Some(obj) = enriched.as_object_mut() {
            obj.insert("category".to_string(), json!(plan.category));
            obj.insert("relativeDir".to_string(), json!(plan.relative_dir));
            obj.insert("sanitizedName".to_string(), json!(plan.sanitized_name));
            obj.insert("fileName".to_string(), json!(plan.sanitized_name));
        }
        self.call_android_bridge(
            reqwest::Method::POST,
            "/storage/export-visible",
            Some(&enriched),
            20_000,
        )
        .await
    }

    pub async fn android_browser_status(&self) -> (u16, Value) {
        self.call_android_bridge(reqwest::Method::GET, "/browser/status", None, 6_000)
            .await
    }

    pub async fn android_browser_op(&self, body: &Value) -> (u16, Value) {
        self.call_android_bridge(reqwest::Method::POST, "/browser/op", Some(body), 45_000)
            .await
    }

    pub async fn android_browser_search(
        &self,
        query: &str,
        engine: Option<&str>,
        max_results: Option<usize>,
    ) -> (u16, Value) {
        let q = query.trim();
        if q.is_empty() {
            return (400, json!({ "ok": false, "error": "query is required" }));
        }
        let (engine_id, template) = match resolve_android_search_engine(engine) {
            Ok(pair) => pair,
            Err(err) => return (400, json!({ "ok": false, "error": err })),
        };
        let payload = json!({
            "query": q,
            "engine": engine_id,
            "urlTemplate": template,
            "maxResults": max_results.unwrap_or(8).clamp(1, 20),
        });
        self.call_android_bridge(
            reqwest::Method::POST,
            "/browser/search",
            Some(&payload),
            45_000,
        )
        .await
    }
}

fn map_vscreen_to_a11y_payload(action: MobileActionClass, body: &Value) -> Option<Value> {
    match action {
        MobileActionClass::ObserveTree => Some(json!({ "action": "observe_tree" })),
        MobileActionClass::ObserveScreenshot => {
            let mut m = serde_json::Map::new();
            m.insert("action".to_string(), json!("screenshot"));
            if let Some(mw) = body.get("maxWidth").filter(|v| !v.is_null()) {
                m.insert("maxWidth".to_string(), mw.clone());
            }
            if let Some(q) = body.get("quality").filter(|v| !v.is_null()) {
                m.insert("quality".to_string(), q.clone());
            }
            Some(Value::Object(m))
        }
        MobileActionClass::VScreenLaunch => {
            let pkg = body.get("packageName").and_then(Value::as_str)?;
            let mut m = serde_json::Map::new();
            m.insert("action".to_string(), json!("launch_app"));
            m.insert("packageName".to_string(), json!(pkg));
            if let Some(act) = body
                .get("activity")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                m.insert("activity".to_string(), json!(act));
            }
            Some(Value::Object(m))
        }
        MobileActionClass::VScreenAct => {
            let sub = body.get("action").and_then(Value::as_str).unwrap_or("");
            let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
            match sub {
                "tap" | "click" => Some(json!({
                    "action": "click",
                    "x": args.get("x").cloned().unwrap_or(Value::Null),
                    "y": args.get("y").cloned().unwrap_or(Value::Null),
                })),
                "swipe" => Some(json!({
                    "action": "swipe",
                    "x1": args.get("x1").or_else(|| args.get("x")).cloned().unwrap_or(Value::Null),
                    "y1": args.get("y1").or_else(|| args.get("y")).cloned().unwrap_or(Value::Null),
                    "x2": args.get("x2").cloned().unwrap_or(Value::Null),
                    "y2": args.get("y2").cloned().unwrap_or(Value::Null),
                    "durationMs": args.get("durationMs").cloned().unwrap_or(json!(300)),
                })),
                "text" | "set_text" => Some(json!({
                    "action": "set_text",
                    "text": args.get("text").cloned().unwrap_or(json!("")),
                })),
                "keyevent" | "global_action" => {
                    let raw_key = args
                        .get("globalAction")
                        .or_else(|| args.get("key"))
                        .or_else(|| args.get("keycode"))
                        .or_else(|| body.get("globalAction"))
                        .or_else(|| body.get("key"))
                        .or_else(|| body.get("keycode"));
                    let mapped = raw_key
                        .and_then(map_android_keycode_to_global_action)
                        .unwrap_or("back");
                    let mut m = serde_json::Map::new();
                    m.insert("action".to_string(), json!("global_action"));
                    m.insert("globalAction".to_string(), json!(mapped));
                    if let Some(rk) = raw_key.filter(|v| !v.is_null()) {
                        m.insert("key".to_string(), rk.clone());
                    }
                    Some(Value::Object(m))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::mobile_device_op::MobileSecurityMode;

    fn make_test_runtime(name: &str) -> (Arc<KernelRuntime>, tempfile::TempDir) {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix(&format!("ha-mobile-pdp-{name}-"))
            .tempdir_in(temp_root)
            .expect("create mobile pdp test tempdir");
        let dir = tmp.path().to_path_buf();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        (rt, tmp)
    }

    #[tokio::test]
    async fn device_security_config_round_trip_and_pdp_blocks_before_http() {
        let (rt, _tmp) = make_test_runtime("roundtrip");
        let got = rt.get_mobile_device_security().expect("get defaults");
        assert_eq!(got["config"]["securityMode"], "daily_driver");

        let saved = rt
            .put_mobile_device_security(MobileDeviceSecurityConfig {
                security_mode: MobileSecurityMode::SpareUnattended,
                allow_remote_control: false,
                preferred_channel: ha_operators::mobile_device_op::VScreenChannelPreference::ShizukuAdb,
                extra_blocked_packages: vec!["com.example.secretpay".into()],
            })
            .expect("put config");
        assert_eq!(saved["config"]["securityMode"], "spare_unattended");
        assert_eq!(saved["config"]["allowRemoteControl"], false);

        // Hard-deny payment package in SpareUnattended BEFORE hitting loopback server
        let (status, resp) = rt
            .vscreen_dispatch_mut_or_observe(
                "http://127.0.0.1:1",
                MobileActionClass::VScreenLaunch,
                "/api/vscreen/launch",
                "/vscreen/launch_app",
                json!({
                    "displayId": 2,
                    "packageName": "com.eg.android.AlipayGphone"
                }),
                false,
            )
            .await;
        assert_eq!(status, 403);
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["decision"], "deny");

        // Remote caller denied when allowRemoteControl == false
        let (status_remote, resp_remote) = rt
            .vscreen_dispatch_mut_or_observe(
                "http://127.0.0.1:1",
                MobileActionClass::VScreenCreate,
                "/api/vscreen/create",
                "/vscreen/create",
                json!({ "width": 720, "height": 1280 }),
                true,
            )
            .await;
        assert_eq!(status_remote, 403);
        assert_eq!(resp_remote["reason"], "remote_control_disabled");

        // Re-enable remote control and test Display 0 conflict pause BEFORE hitting loopback
        rt.put_mobile_device_security(MobileDeviceSecurityConfig {
            security_mode: MobileSecurityMode::DailyDriver,
            allow_remote_control: true,
            ..Default::default()
        })
        .unwrap();
        let (status_conflict, resp_conflict) = rt
            .vscreen_dispatch_mut_or_observe(
                "http://127.0.0.1:1",
                MobileActionClass::VScreenAct,
                "/api/vscreen/act",
                "/vscreen/act",
                json!({
                    "displayId": 2,
                    "packageName": "com.android.chrome",
                    "display0Package": "com.android.chrome",
                    "action": "tap",
                    "args": { "x": 10, "y": 20 }
                }),
                true,
            )
            .await;
        assert_eq!(status_conflict, 200);
        assert_eq!(resp_conflict["ok"], false);
        assert_eq!(resp_conflict["conflictPaused"], true);
    }

    #[tokio::test]
    async fn loopback_dispatch_uses_token_and_maps_launch_app_and_preflight_conflict() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (rt, tmp) = make_test_runtime("loopback");
        ha_types::atomic_write_str(&tmp.path().join(VSCREEN_TOKEN_FILENAME), "abcdef0123456789\n").unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let (status_line, body) = if first_line.starts_with("GET /vscreen/health ") {
                    (
                        "200 OK",
                        json!({
                            "ok": true,
                            "pid": 1234,
                            "uid": 2000,
                            "mode": "shizuku_adb",
                            "displays": [
                                { "displayId": 2, "width": 720, "height": 1280, "dpi": 320, "name": "ha", "packageName": "com.eg.android.AlipayGphone" }
                            ],
                            "display0Package": "com.android.launcher"
                        })
                        .to_string(),
                    )
                } else if first_line.starts_with("POST /vscreen/launch_app ") {
                    let raw_lower = raw.to_ascii_lowercase();
                    if raw_lower.contains("x-ha-vscreen-token: abcdef0123456789") {
                        (
                            "200 OK",
                            json!({
                                "ok": true,
                                "displayId": 2,
                                "packageName": "com.android.chrome",
                                "display0Package": "com.android.launcher",
                                "conflictPaused": false
                            })
                            .to_string(),
                        )
                    } else {
                        ("401 Unauthorized", json!({ "ok": false, "error": "unauthorized" }).to_string())
                    }
                } else {
                    ("404 Not Found", json!({ "ok": false, "error": "not_found" }).to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let (st_health, health_val) = rt.vscreen_status_with_base(&base_url, None, false).await;
        assert_eq!(st_health, 200);
        assert_eq!(health_val["ok"], true);
        assert_eq!(health_val["channel"], "shizuku_adb");
        assert_eq!(health_val["tokenConfigured"], true);

        // Standard launch reaches /vscreen/launch_app with X-HA-VScreen-Token and DailyDriver PiP indicator
        let (st_launch, launch_val) = rt
            .vscreen_dispatch_mut_or_observe(
                &base_url,
                MobileActionClass::VScreenLaunch,
                "/api/vscreen/launch",
                "/vscreen/launch_app",
                json!({ "displayId": 2, "packageName": "com.android.chrome" }),
                false,
            )
            .await;
        assert_eq!(st_launch, 200);
        assert_eq!(launch_val["ok"], true);
        assert_eq!(launch_val["decision"], "allow_with_pip");
        assert_eq!(launch_val["pipIndicator"], true);

        // vscreen.act WITHOUT packageName discovers Alipay on displayId 2 via preflight health and hard-denies!
        let (st_act, act_val) = rt
            .vscreen_dispatch_mut_or_observe(
                &base_url,
                MobileActionClass::VScreenAct,
                "/api/vscreen/act",
                "/vscreen/act",
                json!({ "displayId": 2, "action": "tap", "args": { "x": 100, "y": 200 } }),
                false,
            )
            .await;
        assert_eq!(st_act, 403);
        assert_eq!(act_val["decision"], "deny");

        // Negative observe param on a standard (non-banking) app fails closed before touching loopback
        let (st_bad, bad_val) = rt
            .vscreen_dispatch_mut_or_observe(
                &base_url,
                MobileActionClass::ObserveScreenshot,
                "/api/vscreen/observe",
                "/vscreen/observe",
                json!({ "displayId": 2, "packageName": "com.android.chrome", "maxWidth": -1 }),
                false,
            )
            .await;
        assert_eq!(st_bad, 400);
        assert_eq!(bad_val["blockedReason"], "invalid_vscreen_params");

        srv.abort();
    }

    #[tokio::test]
    async fn export_plan_and_export_visible_fail_closed_on_unknown_category() {
        let (rt, _tmp) = make_test_runtime("export-plan");
        let (ok_st, ok_val) = rt.android_export_plan("report:1.pdf", "document");
        assert_eq!(ok_st, 200);
        assert_eq!(ok_val["category"], "document");
        assert_eq!(ok_val["relativeDir"], "Documents/HumanAgent");
        assert_eq!(ok_val["sanitizedName"], "report_1.pdf");

        let (bad_st, bad_val) = rt.android_export_plan("report.pdf", "unknown_cat");
        assert_eq!(bad_st, 400);
        assert_eq!(bad_val["blockedReason"], "invalid_export_plan");

        let (vis_bad_st, vis_bad_val) = rt
            .android_export_visible(&json!({ "fileName": "report.pdf", "category": "other" }))
            .await;
        assert_eq!(vis_bad_st, 400);
        assert_eq!(vis_bad_val["blockedReason"], "invalid_export_plan");
    }

    #[tokio::test]
    async fn wait_for_package_polls_single_shot_a11y_status_in_rust() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (rt, tmp) = make_test_runtime("wait-pkg");
        ha_types::atomic_write_str(&tmp.path().join(ANDROID_BRIDGE_TOKEN_FILENAME), "bridge-tok-123\n").unwrap();

        let polls = Arc::new(AtomicUsize::new(0));
        let polls_srv = Arc::clone(&polls);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Remove distracting comment about env var
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let body = if first_line.starts_with("GET /a11y/status ") {
                    let c = polls_srv.fetch_add(1, Ordering::SeqCst);
                    let pkg = if c >= 2 { "com.android.settings" } else { "com.android.launcher" };
                    json!({
                        "ok": true,
                        "foregroundPackage": pkg,
                        "foregroundActivity": ".Main",
                        "userTakeoverActive": false
                    })
                    .to_string()
                } else if first_line.starts_with("GET /health ") {
                    json!({ "ok": true, "userTakeoverActive": false }).to_string()
                } else {
                    json!({ "ok": false, "error": "unexpected_route" }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let (st, val) = rt
            .android_a11y_action_with_bridge_url(
                &format!("http://{addr}"),
                json!({
                    "action": "wait_for_package",
                    "packageName": "com.android.settings",
                    "timeoutMs": 2000,
                    "pollIntervalMs": 50
                }),
                false,
            )
            .await;
        assert_eq!(st, 200);
        assert_eq!(val["ok"], true);
        assert_eq!(val["foregroundPackage"], "com.android.settings");
        assert!(polls.load(Ordering::SeqCst) >= 3);
        srv.abort();
    }
}
