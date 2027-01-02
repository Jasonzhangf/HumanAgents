//! Plane 8 — Pluggable Modular Telemetry Sidecar: `plugin-telemetry`.
//!
//! Collects built-in lifecycle/KV-cache/reclaim metrics plus dynamic external modules
//! under `<data_root>/telemetry/modules/*.json`, dual-writes to local rolling JSONL
//! and the configured ZTerm File Hub (`t2s` NAS), and pulls remote telemetry over
//! ZTerm Relay back to the host.

mod collectors;
mod storage;

use collectors::{
    list_all_modules, parse_external_module_kind, register_external_module,
    remove_external_module, ExternalModuleKind, ExternalModuleManifest,
};
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, find_rule, is_hermetic_mode, opt_bool, opt_str, opt_u64, resolve_data_root,
    run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use storage::{
    discover_zterm_hub_config, load_config, load_history, parse_storage_mode,
    persist_snapshot_local, pull_from_hub, push_snapshot_to_hub, relay_pull_nodes,
    resolve_node_id, save_config, StorageMode,
};

#[derive(Clone, Copy)]
enum TelemetryMethod {
    Status,
    Modules,
    Collect,
    History,
    StorageStatus,
    ModuleRegister,
    ModuleToggle,
    ModuleRemove,
    ConfigureStorage,
    PushHub,
    PullHub,
    RelayPull,
}

// @table:protocols object=TelemetryMethod module=plugin_telemetry dir=in
const TELEMETRY_METHOD_TABLE: &[(&str, TelemetryMethod)] = &[
    ("telemetry.status", TelemetryMethod::Status),
    ("telemetry.modules", TelemetryMethod::Modules),
    ("telemetry.collect", TelemetryMethod::Collect),
    ("telemetry.snapshot", TelemetryMethod::Collect),
    ("telemetry.history", TelemetryMethod::History),
    ("telemetry.storage_status", TelemetryMethod::StorageStatus),
    ("telemetry.storage", TelemetryMethod::StorageStatus),
    ("telemetry.module_register", TelemetryMethod::ModuleRegister),
    ("telemetry.module_toggle", TelemetryMethod::ModuleToggle),
    ("telemetry.module_remove", TelemetryMethod::ModuleRemove),
    ("telemetry.configure_storage", TelemetryMethod::ConfigureStorage),
    ("telemetry.push_hub", TelemetryMethod::PushHub),
    ("telemetry.pull_hub", TelemetryMethod::PullHub),
    ("telemetry.relay_pull", TelemetryMethod::RelayPull),
];

fn gateway_url(params: &Value) -> String {
    if let Some(u) = opt_str(params, "gatewayUrl") {
        return u.to_string();
    }
    std::env::var("HA_GATEWAY_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:10086".to_string())
}

fn opt_str_vec(params: &Value, key: &str) -> Option<Vec<String>> {
    params.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let data_root: PathBuf = resolve_data_root(&params);
    let hermetic = is_hermetic_mode(&params, ctx);
    let mut cfg = load_config(&data_root)?;
    let node_id = opt_str(&params, "nodeId")
        .map(str::to_string)
        .unwrap_or_else(|| resolve_node_id(&data_root));
    let Some((_, action)) = find_rule(TELEMETRY_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("telemetry table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-telemetry", method));
    };

    match action {
        TelemetryMethod::Status => {
            let hub = discover_zterm_hub_config(8_000, hermetic).await;
            Ok(json!({
                "ok": true,
                "plugin": "telemetry",
                "pluginVersion": version,
                "nodeId": node_id,
                "storageMode": cfg.mode,
                "autoSync": cfg.auto_sync,
                "moduleCount": list_all_modules(&data_root, &cfg).len(),
                "hub": hub,
            }))
        }
        TelemetryMethod::Modules => Ok(json!({
            "ok": true,
            "modules": list_all_modules(&data_root, &cfg),
        })),
        TelemetryMethod::Collect => {
            let requested = opt_str_vec(&params, "modules");
            let persist = opt_bool(&params, "persist").unwrap_or(false);
            let sync_hub = opt_bool(&params, "syncHub").unwrap_or(cfg.auto_sync && persist);
            let gw = gateway_url(&params);
            let snap = collectors::collect_all(
                &data_root,
                &node_id,
                &gw,
                requested.as_deref(),
                &cfg,
                hermetic,
            )
            .await;
            let local_path = if persist {
                Some(
                    persist_snapshot_local(&data_root, &node_id, &snap)?
                        .display()
                        .to_string(),
                )
            } else {
                None
            };
            let hub_sync = if sync_hub && cfg.mode != StorageMode::Local {
                match push_snapshot_to_hub(&data_root, &cfg, &node_id, &snap, hermetic).await {
                    Ok(v) => v,
                    Err(e) => json!({ "ok": false, "error": e.message }),
                }
            } else {
                json!({ "skipped": true })
            };
            Ok(json!({
                "ok": true,
                "snapshot": snap,
                "localPath": local_path,
                "hubSync": hub_sync,
            }))
        }
        TelemetryMethod::History => {
            let node_filter = opt_str(&params, "nodeId");
            let limit = opt_u64(&params, "limit").unwrap_or(20) as usize;
            let items = load_history(&data_root, node_filter, limit);
            Ok(json!({ "ok": true, "count": items.len(), "items": items }))
        }
        TelemetryMethod::StorageStatus => {
            let hub = discover_zterm_hub_config(8_000, hermetic).await;
            Ok(json!({
                "ok": true,
                "nodeId": node_id,
                "config": cfg,
                "hub": hub,
            }))
        }
        TelemetryMethod::ModuleRegister => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let kind = opt_str(&params, "kind")
                .and_then(parse_external_module_kind)
                .unwrap_or(ExternalModuleKind::Command);
            let manifest = ExternalModuleManifest {
                id: id.to_string(),
                description: opt_str(&params, "description").unwrap_or("").to_string(),
                enabled: opt_bool(&params, "enabled").unwrap_or(true),
                kind,
                command: opt_str(&params, "command").map(str::to_string),
                args: opt_str_vec(&params, "args").unwrap_or_default(),
                url: opt_str(&params, "url").map(str::to_string),
                timeout_ms: opt_u64(&params, "timeoutMs").unwrap_or(10_000),
                tags: opt_str_vec(&params, "tags").unwrap_or_default(),
            };
            let saved = register_external_module(&data_root, manifest)?;
            Ok(json!({ "ok": true, "module": saved }))
        }
        TelemetryMethod::ModuleToggle => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let enabled = opt_bool(&params, "enabled").unwrap_or(true);
            cfg.disabled_modules.retain(|m| m != id);
            if !enabled {
                cfg.disabled_modules.push(id.to_string());
                cfg.disabled_modules.sort();
            }
            save_config(&data_root, &cfg)?;
            Ok(json!({ "ok": true, "id": id, "enabled": enabled }))
        }
        TelemetryMethod::ModuleRemove => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let removed = remove_external_module(&data_root, id)?;
            cfg.disabled_modules.retain(|m| m != id);
            save_config(&data_root, &cfg)?;
            Ok(json!({ "ok": true, "id": id, "removed": removed }))
        }
        TelemetryMethod::ConfigureStorage => {
            if let Some(m) = opt_str(&params, "mode") {
                cfg.mode = parse_storage_mode(m).ok_or_else(|| {
                    RpcServiceError::invalid_params(format!("invalid storage mode: `{m}`"))
                })?;
            }
            if let Some(r) = opt_str(&params, "hubRoute") {
                cfg.hub_route = r.to_string();
            }
            if let Some(t) = opt_str(&params, "hubTarget") {
                cfg.hub_target = t.to_string();
            }
            if let Some(p) = opt_str(&params, "hubPrefix") {
                cfg.hub_prefix = storage::validate_safe_segment(p, "hubPrefix")?;
            }
            if let Some(d) = opt_u64(&params, "retentionDays") {
                cfg.retention_days = d.clamp(1, 365);
            }
            if let Some(a) = opt_bool(&params, "autoSync") {
                cfg.auto_sync = a;
            }
            save_config(&data_root, &cfg)?;
            Ok(json!({ "ok": true, "config": cfg }))
        }
        TelemetryMethod::PushHub => {
            let gw = gateway_url(&params);
            let requested = opt_str_vec(&params, "modules");
            let snap = collectors::collect_all(
                &data_root,
                &node_id,
                &gw,
                requested.as_deref(),
                &cfg,
                hermetic,
            )
            .await;
            let local_path = persist_snapshot_local(&data_root, &node_id, &snap)?;
            let hub_res = push_snapshot_to_hub(&data_root, &cfg, &node_id, &snap, hermetic).await?;
            Ok(json!({
                "ok": true,
                "localPath": local_path.display().to_string(),
                "hubSync": hub_res,
            }))
        }
        TelemetryMethod::PullHub => {
            let node_filter = opt_str(&params, "nodeId");
            let limit = opt_u64(&params, "limit").unwrap_or(10) as usize;
            pull_from_hub(&data_root, &cfg, node_filter, limit, hermetic).await
        }
        TelemetryMethod::RelayPull => {
            let sync_hub = opt_bool(&params, "syncHub").unwrap_or(cfg.auto_sync);
            let mut explicit = Vec::new();
            if let Some(arr) = params.get("targets").and_then(Value::as_array) {
                for item in arr {
                    if let (Some(nid), Some(ep)) = (
                        item.get("nodeId").and_then(Value::as_str),
                        item.get("endpoint").and_then(Value::as_str),
                    ) {
                        explicit.push((nid.to_string(), ep.to_string()));
                    }
                }
            }
            relay_pull_nodes(&data_root, &cfg, &explicit, sync_hub, hermetic).await
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = SidecarTransportConfig::from_env_and_args();
    let meta = build_meta(
        "plugin-telemetry",
        "0.1.0",
        PluginKind::Patrol,
        PluginRiskTier::Low,
        TELEMETRY_METHOD_TABLE.iter().map(|(m, _)| *m).collect(),
        TELEMETRY_METHOD_TABLE.iter().map(|(m, _)| *m).collect(),
    );
    let version = meta.version.clone();
    let service = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_method(&method, params, &ctx, &ver).await })
    });
    run_sidecar_server(service, config).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
                .join(format!("plugin-telemetry-{tag}-{}", uuid::Uuid::new_v4().simple()));
            fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            if self.0.exists() {
                if let Err(err) = fs::remove_dir_all(&self.0) {
                    eprintln!("cleanup warning: {err}");
                }
            }
        }
    }

    fn test_ctx() -> SidecarCallContext {
        SidecarCallContext {
            rehearsal_mode: None,
            drain: std::sync::Arc::new(plugin_common::DrainController::default()),
        }
    }

    #[tokio::test]
    async fn registers_runs_toggles_removes_external_module_and_blocks_redline() {
        let root = TempRoot::new("ext-mod");
        let ctx = test_ctx();
        let dr = root.0.display().to_string();

        // Red-line blocked.
        let bad = handle_method(
            "telemetry.module_register",
            json!({ "dataRoot": dr, "id": "bad.mod", "command": "rm -rf /" }),
            &ctx,
            "0.1.0",
        )
        .await;
        assert!(bad.is_err());

        // Safe command module registered and executed.
        handle_method(
            "telemetry.module_register",
            json!({ "dataRoot": dr, "id": "custom.echo", "command": "/bin/echo", "args": ["{\"metric\":42}"] }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("register");

        let res = handle_method(
            "telemetry.collect",
            json!({ "dataRoot": dr, "mode": "hermetic", "modules": ["custom.echo"], "persist": true, "syncHub": false }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("collect");
        let mods = res["snapshot"]["modules"].as_array().expect("mods");
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0]["id"], "custom.echo");

        handle_method(
            "telemetry.module_toggle",
            json!({ "dataRoot": dr, "id": "custom.echo", "enabled": false }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("toggle");
        let res2 = handle_method(
            "telemetry.collect",
            json!({ "dataRoot": dr, "mode": "hermetic", "modules": ["custom.echo"], "syncHub": false }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("collect disabled");
        assert!(res2["snapshot"]["modules"].as_array().expect("mods").is_empty());

        let rm = handle_method(
            "telemetry.module_remove",
            json!({ "dataRoot": dr, "id": "custom.echo" }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("remove");
        assert_eq!(rm["removed"], true);
    }

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn dual_write_mounted_hub_and_relay_pull_round_trip() {
        let _guard = ENV_LOCK.lock().await;
        let root = TempRoot::new("hub-relay");
        let mount = root.0.join("fake-mount");
        fs::create_dir_all(mount.join("share")).expect("mkdir mount");
        let fake_zterm = root.0.join("fake-zterm");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"hub\" ] && [ \"$2\" = \"config\" ]; then\n  printf '%s' '{{\"ok\":true,\"config\":{{\"defaultStorageDeviceId\":\"t2s\",\"defaultStorageRoot\":\"/nas\",\"shareDirName\":\"share\",\"localMountRoot\":\"{}\"}}}}'\n  exit 0\nfi\nexit 1\n",
            mount.display()
        );
        fs::write(&fake_zterm, script).expect("write fake zterm");
        fs::set_permissions(&fake_zterm, fs::Permissions::from_mode(0o755)).expect("chmod");
        std::env::set_var("HA_ZTERM_BIN", &fake_zterm);

        // Start minimal loopback mock remote node serving /api/telemetry/snapshot.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _n = sock.read(&mut buf).await.unwrap_or(0);
                let body = r#"{"ok":true,"result":{"schema":"humanagent.telemetry.v1","nodeId":"coder2","summary":{"healthy":true}}}"#;
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                sock.write_all(resp.as_bytes()).await.expect("write resp");
            }
        });

        let dr = root.0.display().to_string();
        let ctx = test_ctx();
        let pulled = handle_method(
            "telemetry.relay_pull",
            json!({
                "dataRoot": dr,
                "syncHub": true,
                "targets": [{ "nodeId": "coder2", "endpoint": format!("http://127.0.0.1:{port}") }]
            }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("relay_pull");
        srv.await.expect("srv");
        assert_eq!(pulled["results"][0]["ok"], true);
        assert_eq!(pulled["results"][0]["hubSync"]["transport"], "local_mount");

        let hub_items = handle_method(
            "telemetry.pull_hub",
            json!({ "dataRoot": dr, "nodeId": "coder2", "limit": 5 }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("pull_hub");
        assert_eq!(hub_items["count"], 1);
        assert_eq!(hub_items["items"][0]["nodeId"], "coder2");
        std::env::remove_var("HA_ZTERM_BIN");
    }

    #[tokio::test]
    async fn unmounted_zterm_hub_cli_put_list_get_round_trip_and_fault_isolation() {
        let _guard = ENV_LOCK.lock().await;
        let root = TempRoot::new("unmounted-hub");
        let store_dir = root.0.join("hub-store");
        fs::create_dir_all(&store_dir).expect("mkdir store");
        let fake_zterm = root.0.join("fake-zterm-cli");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"hub\" ] && [ \"$2\" = \"config\" ]; then\n  printf '%s' '{{\"ok\":true,\"config\":{{\"defaultStorageDeviceId\":\"t2s\",\"defaultStorageRoot\":\"/nas\",\"shareDirName\":\"share\",\"localMountRoot\":\"/nonexistent/mount/path\"}}}}'\n  exit 0\nfi\nif [ \"$1\" = \"hub\" ] && [ \"$2\" = \"put\" ]; then\n  src=\"$3\"\n  name=$(basename \"$src\")\n  cp \"$src\" \"{store}/$name\"\n  printf '%s' \"{{\\\"ok\\\":true,\\\"itemId\\\":\\\"$name\\\",\\\"hubRelPath\\\":\\\"share/telemetry/$name\\\"}}\"\n  exit 0\nfi\nif [ \"$1\" = \"hub\" ] && [ \"$2\" = \"list\" ]; then\n  files=$(ls \"{store}\" | sed 's/.*/{{\"itemId\":\"&\",\"fileName\":\"&\"}}/' | paste -sd, -)\n  printf '%s' \"{{\\\"ok\\\":true,\\\"items\\\":[$files]}}\"\n  exit 0\nfi\nif [ \"$1\" = \"hub\" ] && [ \"$2\" = \"get\" ]; then\n  item=\"$3\"\n  out=\"$5\"\n  cp \"{store}/$item\" \"$out/$item\"\n  printf '%s' \"{{\\\"ok\\\":true,\\\"path\\\":\\\"$out/$item\\\"}}\"\n  exit 0\nfi\nexit 1\n",
            store = store_dir.display()
        );
        fs::write(&fake_zterm, script).expect("write fake zterm cli");
        fs::set_permissions(&fake_zterm, fs::Permissions::from_mode(0o755)).expect("chmod");
        std::env::set_var("HA_ZTERM_BIN", &fake_zterm);

        let dr = root.0.display().to_string();
        let ctx = test_ctx();
        handle_method(
            "telemetry.module_register",
            json!({ "dataRoot": dr, "id": "failing.probe", "command": "/usr/bin/false" }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("register failing probe");

        let pushed = handle_method(
            "telemetry.push_hub",
            json!({
                "dataRoot": dr,
                "nodeId": "mac-studio",
                "gatewayUrl": "http://127.0.0.1:1"
            }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("push_hub");
        assert_eq!(pushed["hubSync"]["transport"], "zterm_hub_cli");

        let pulled = handle_method(
            "telemetry.pull_hub",
            json!({ "dataRoot": dr, "nodeId": "mac-studio", "limit": 5 }),
            &ctx,
            "0.1.0",
        )
        .await
        .expect("pull_hub");
        assert_eq!(pulled["transport"], "zterm_hub_cli");
        assert_eq!(pulled["count"], 1);
        assert_eq!(pulled["items"][0]["ok"], true);
        std::env::remove_var("HA_ZTERM_BIN");
    }
}
