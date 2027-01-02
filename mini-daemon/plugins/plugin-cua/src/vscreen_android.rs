//! Table-driven `vscreen.*` and `android.*` handlers for `plugin-cua`.
//!
//! Never emits fake `ok: true` stubs on live paths: probes real `adb` when present and
//! returns structured `RpcServiceError` (`NOT_SUPPORTED_ON_HOST` / `ANDROID_DEVICE_NOT_CONNECTED`)
//! whenever the host lacks Android hardware or an active virtual-screen/device-agent bridge.

use appsdk_table_engine::find_rule;
use plugin_common::{
    atomic_write_json_file, is_dangerous_command, locate_cli_binary, opt_str, opt_u64,
    read_json_file_or_default, resolve_data_root, run_cli_capture, RpcServiceError,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const ERR_NOT_SUPPORTED_ON_HOST: i64 = -32030;
pub const ERR_ANDROID_DEVICE_NOT_CONNECTED: i64 = -32031;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    VScreenStatus,
    VScreenAction,
    AndroidStatus,
    AndroidStoragePolicy,
    AndroidDeviceSecurity,
    AndroidStorageUsage,
    AndroidStorageList,
    AndroidStorageRead,
    AndroidSandboxExec,
    AndroidBridgeRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostBridgeRoute {
    pub method: &'static str,
    pub domain: &'static str,
    pub kind: RouteKind,
    pub requires_device: bool,
    pub summary: &'static str,
}

// @table:protocols object=HostBridgeRoute module=plugin_cua_vscreen_android dir=in
pub const HOST_BRIDGE_ROUTE_TABLE: &[HostBridgeRoute] = &[
    HostBridgeRoute { method: "vscreen.status", domain: "vscreen", kind: RouteKind::VScreenStatus, requires_device: false, summary: "Report virtual screen backend availability" },
    HostBridgeRoute { method: "vscreen.create", domain: "vscreen", kind: RouteKind::VScreenAction, requires_device: true, summary: "Create virtual display session" },
    HostBridgeRoute { method: "vscreen.destroy", domain: "vscreen", kind: RouteKind::VScreenAction, requires_device: true, summary: "Destroy virtual display session" },
    HostBridgeRoute { method: "vscreen.launch", domain: "vscreen", kind: RouteKind::VScreenAction, requires_device: true, summary: "Launch app on virtual display" },
    HostBridgeRoute { method: "vscreen.observe", domain: "vscreen", kind: RouteKind::VScreenAction, requires_device: true, summary: "Capture virtual display frame/tree" },
    HostBridgeRoute { method: "vscreen.act", domain: "vscreen", kind: RouteKind::VScreenAction, requires_device: true, summary: "Dispatch input action to virtual display" },
    HostBridgeRoute { method: "android.status", domain: "android", kind: RouteKind::AndroidStatus, requires_device: false, summary: "Probe ADB availability and connected Android devices" },
    HostBridgeRoute { method: "android.storage_policy", domain: "android", kind: RouteKind::AndroidStoragePolicy, requires_device: false, summary: "Read or persist Android storage policy config" },
    HostBridgeRoute { method: "android.storage_usage", domain: "android", kind: RouteKind::AndroidStorageUsage, requires_device: true, summary: "Query Android external storage usage via ADB" },
    HostBridgeRoute { method: "android.storage_list", domain: "android", kind: RouteKind::AndroidStorageList, requires_device: true, summary: "List Android external storage directory via ADB" },
    HostBridgeRoute { method: "android.storage_read", domain: "android", kind: RouteKind::AndroidStorageRead, requires_device: true, summary: "Read bounded bytes from Android external storage via ADB" },
    HostBridgeRoute { method: "android.storage_cleanup", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Cleanup temporary Android storage files" },
    HostBridgeRoute { method: "android.device_security", domain: "android", kind: RouteKind::AndroidDeviceSecurity, requires_device: false, summary: "Read or persist Android device security config" },
    HostBridgeRoute { method: "android.sandbox.status", domain: "android", kind: RouteKind::AndroidStatus, requires_device: false, summary: "Report Android sandbox availability" },
    HostBridgeRoute { method: "android.sandbox.toggle", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Toggle Android sandbox state" },
    HostBridgeRoute { method: "android.sandbox.exec", domain: "android", kind: RouteKind::AndroidSandboxExec, requires_device: true, summary: "Run bounded command inside connected Android device via ADB shell" },
    HostBridgeRoute { method: "android.sandbox.mirror", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Mirror files into Android sandbox" },
    HostBridgeRoute { method: "android.sandbox.reset", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Reset Android sandbox" },
    HostBridgeRoute { method: "android.a11y.status", domain: "android", kind: RouteKind::AndroidStatus, requires_device: false, summary: "Report Android accessibility bridge availability" },
    HostBridgeRoute { method: "android.a11y.action", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Dispatch Android accessibility action" },
    HostBridgeRoute { method: "android.browser.status", domain: "android", kind: RouteKind::AndroidStatus, requires_device: false, summary: "Report Android browser bridge availability" },
    HostBridgeRoute { method: "android.browser.op", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Execute Android browser operation" },
    HostBridgeRoute { method: "android.browser.search", domain: "android", kind: RouteKind::AndroidBridgeRequired, requires_device: true, summary: "Run search on Android browser bridge" },
];

pub fn lookup_route(method: &str) -> Option<&'static HostBridgeRoute> {
    find_rule(HOST_BRIDGE_ROUTE_TABLE, |r| r.method == method)
        .ok()
        .flatten()
}

pub fn advertised_methods() -> Vec<&'static str> {
    HOST_BRIDGE_ROUTE_TABLE.iter().map(|r| r.method).collect()
}

fn not_supported(method: &str, detail: &str) -> RpcServiceError {
    RpcServiceError::new(
        ERR_NOT_SUPPORTED_ON_HOST,
        format!("NOT_SUPPORTED_ON_HOST: {method} ({detail})"),
    )
}

fn device_not_connected(method: &str) -> RpcServiceError {
    RpcServiceError::new(
        ERR_ANDROID_DEVICE_NOT_CONNECTED,
        format!("ANDROID_DEVICE_NOT_CONNECTED: {method} requires an online ADB device"),
    )
}

fn locate_adb_binary() -> Option<PathBuf> {
    locate_cli_binary("HA_ADB_BIN", "adb")
}

#[derive(Debug, Clone)]
struct AdbProbe {
    bin: Option<PathBuf>,
    devices: Vec<String>,
    probe_error: Option<String>,
}

async fn probe_adb(timeout_ms: u64) -> AdbProbe {
    let Some(bin) = locate_adb_binary() else {
        return AdbProbe {
            bin: None,
            devices: Vec::new(),
            probe_error: None,
        };
    };
    match run_cli_capture(&bin, &["devices"], timeout_ms.min(5_000)).await {
        Ok((true, _, stdout, _)) => {
            let devices = stdout
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let mut parts = line.split_whitespace();
                    let serial = parts.next()?;
                    let state = parts.next()?;
                    (state == "device").then(|| serial.to_string())
                })
                .collect();
            AdbProbe {
                bin: Some(bin),
                devices,
                probe_error: None,
            }
        }
        Ok((false, code, _, stderr)) => AdbProbe {
            bin: Some(bin),
            devices: Vec::new(),
            probe_error: Some(format!("adb devices exited {code}: {stderr}")),
        },
        Err(err) => AdbProbe {
            bin: Some(bin),
            devices: Vec::new(),
            probe_error: Some(err.message),
        },
    }
}

fn select_device<'a>(
    method: &str,
    probe: &'a AdbProbe,
    params: &'a Value,
) -> Result<(&'a Path, &'a str), RpcServiceError> {
    let bin = probe
        .bin
        .as_deref()
        .ok_or_else(|| not_supported(method, "adb binary not found (set HA_ADB_BIN or install platform-tools)"))?;
    if probe.devices.is_empty() {
        return Err(device_not_connected(method));
    }
    if let Some(requested) = opt_str(params, "serial").or_else(|| opt_str(params, "device")) {
        if let Some(found) = probe.devices.iter().find(|s| s.as_str() == requested) {
            return Ok((bin, found.as_str()));
        }
        return Err(RpcServiceError::new(
            ERR_ANDROID_DEVICE_NOT_CONNECTED,
            format!("ANDROID_DEVICE_NOT_CONNECTED: {method} device `{requested}` is not online"),
        ));
    }
    Ok((bin, probe.devices[0].as_str()))
}

fn validate_android_storage_path(raw: &str) -> Result<String, RpcServiceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['\'', '\n', '\r', '\0'])
        || trimmed.split('/').any(|seg| seg == "..")
    {
        return Err(RpcServiceError::invalid_params("invalid Android storage path"));
    }
    let allowed = ["/sdcard", "/storage/emulated/0"].iter().any(|root| {
        trimmed == *root
            || trimmed
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    if !allowed {
        return Err(RpcServiceError::invalid_params(
            "Android storage path must stay under /sdcard or /storage/emulated/0",
        ));
    }
    Ok(trimmed.to_string())
}

fn is_config_write(params: &Value) -> bool {
    opt_str(params, "httpMethod")
        .or_else(|| opt_str(params, "action"))
        .is_some_and(|m| m.eq_ignore_ascii_case("put") || m.eq_ignore_ascii_case("set"))
        || params.get("config").is_some()
        || params.get("policy").is_some()
}

fn handle_host_config_route(
    method: &str,
    filename: &str,
    params: &Value,
    platform_name: &str,
) -> Result<Value, RpcServiceError> {
    let path = resolve_data_root(params).join(filename);
    if is_config_write(params) {
        let next = params
            .get("config")
            .or_else(|| params.get("policy"))
            .unwrap_or(params);
        atomic_write_json_file(&path, next)?;
        return Ok(json!({
            "ok": true,
            "method": method,
            "hostPlatform": platform_name,
            "permissionGranted": false,
            "enforcementSupported": false,
            "config": next,
        }));
    }
    let current: Value = read_json_file_or_default(&path)?;
    Ok(json!({
        "ok": true,
        "method": method,
        "hostPlatform": platform_name,
        "permissionGranted": false,
        "enforcementSupported": false,
        "reason": if platform_name == "android" { Value::Null } else { json!("NOT_SUPPORTED_ON_HOST") },
        "config": current,
    }))
}

async fn run_adb_shell(
    bin: &Path,
    serial: &str,
    shell_cmd: &str,
    timeout_ms: u64,
) -> Result<Value, RpcServiceError> {
    let (ok, exit_code, stdout, stderr) =
        run_cli_capture(bin, &["-s", serial, "shell", shell_cmd], timeout_ms).await?;
    Ok(json!({
        "ok": ok,
        "serial": serial,
        "exitCode": exit_code,
        "stdout": stdout,
        "stderr": stderr,
    }))
}

pub async fn handle_route(
    route: &'static HostBridgeRoute,
    params: Value,
    dry_run: bool,
    platform_name: &str,
) -> Result<Value, RpcServiceError> {
    if dry_run && route.requires_device {
        return Ok(json!({
            "ok": true,
            "method": route.method,
            "domain": route.domain,
            "mode": "hermetic",
            "dryRun": true,
            "supported": false,
        }));
    }

    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(15_000);
    match route.kind {
        RouteKind::AndroidStoragePolicy => {
            handle_host_config_route(route.method, "android-storage-policy.json", &params, platform_name)
        }
        RouteKind::AndroidDeviceSecurity => {
            handle_host_config_route(route.method, "android-device-security.json", &params, platform_name)
        }
        RouteKind::VScreenStatus => {
            let probe = probe_adb(timeout_ms).await;
            let adb_available = probe.bin.is_some();
            let connected = !probe.devices.is_empty();
            Ok(json!({
                "ok": true,
                "method": route.method,
                "platform": platform_name,
                "available": false,
                "supported": false,
                "adbAvailable": adb_available,
                "adbPath": probe.bin.as_ref().map(|p| p.display().to_string()),
                "connectedDevices": probe.devices,
                "probeError": probe.probe_error,
                "reason": if !connected && adb_available { "ANDROID_DEVICE_NOT_CONNECTED" } else { "NOT_SUPPORTED_ON_HOST" },
            }))
        }
        RouteKind::AndroidStatus => {
            let probe = probe_adb(timeout_ms).await;
            let adb_available = probe.bin.is_some();
            let connected = !probe.devices.is_empty();
            let reason = if !adb_available {
                Some("NOT_SUPPORTED_ON_HOST")
            } else if !connected {
                Some("ANDROID_DEVICE_NOT_CONNECTED")
            } else {
                None
            };
            Ok(json!({
                "ok": true,
                "method": route.method,
                "platform": platform_name,
                "adbAvailable": adb_available,
                "adbPath": probe.bin.as_ref().map(|p| p.display().to_string()),
                "connected": connected,
                "connectedDevices": probe.devices,
                "available": connected,
                "supported": adb_available,
                "probeError": probe.probe_error,
                "reason": reason,
            }))
        }
        RouteKind::VScreenAction | RouteKind::AndroidBridgeRequired => {
            let probe = probe_adb(timeout_ms).await;
            let (_bin, serial) = select_device(route.method, &probe, &params)?;
            let detail = if route.kind == RouteKind::VScreenAction {
                format!("virtual display bridge is not installed on connected device `{serial}`")
            } else {
                format!("operation requires the Android device agent bridge on `{serial}`")
            };
            Err(not_supported(route.method, &detail))
        }
        RouteKind::AndroidSandboxExec => {
            let cmd = opt_str(&params, "command")
                .or_else(|| opt_str(&params, "cmd"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `command` parameter"))?;
            if is_dangerous_command(cmd) {
                return Err(RpcServiceError::new(
                    -32010,
                    format!("host safety red-line blocked command: {cmd}"),
                ));
            }
            let probe = probe_adb(timeout_ms).await;
            let (bin, serial) = select_device(route.method, &probe, &params)?;
            let res = run_adb_shell(bin, serial, cmd, timeout_ms).await?;
            Ok(json!({
                "ok": res["ok"],
                "method": route.method,
                "serial": serial,
                "exitCode": res["exitCode"],
                "stdout": res["stdout"],
                "stderr": res["stderr"],
            }))
        }
        RouteKind::AndroidStorageUsage => {
            let target = validate_android_storage_path(opt_str(&params, "path").unwrap_or("/sdcard"))?;
            let probe = probe_adb(timeout_ms).await;
            let (bin, serial) = select_device(route.method, &probe, &params)?;
            let shell_cmd = format!("du -sk '{target}'");
            run_adb_shell(bin, serial, &shell_cmd, timeout_ms).await
        }
        RouteKind::AndroidStorageList => {
            let target = validate_android_storage_path(opt_str(&params, "path").unwrap_or("/sdcard"))?;
            let probe = probe_adb(timeout_ms).await;
            let (bin, serial) = select_device(route.method, &probe, &params)?;
            let shell_cmd = format!("ls -la '{target}'");
            run_adb_shell(bin, serial, &shell_cmd, timeout_ms).await
        }
        RouteKind::AndroidStorageRead => {
            let target = validate_android_storage_path(
                opt_str(&params, "path")
                    .ok_or_else(|| RpcServiceError::invalid_params("missing `path` parameter"))?,
            )?;
            let max_bytes = opt_u64(&params, "maxBytes").unwrap_or(65_536).clamp(1, 262_144);
            let probe = probe_adb(timeout_ms).await;
            let (bin, serial) = select_device(route.method, &probe, &params)?;
            let shell_cmd = format!("head -c {max_bytes} '{target}'");
            run_adb_shell(bin, serial, &shell_cmd, timeout_ms).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_fake_adb(dir: &Path, name: &str, body: &str) -> PathBuf {
        let bin = dir.join(name);
        std::fs::write(&bin, body).expect("write fake adb");
        let mut perms = std::fs::metadata(&bin).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("chmod");
        bin
    }

    #[tokio::test]
    async fn route_table_and_honest_host_and_adb_errors() {
        assert!(lookup_route("vscreen.status").is_some());
        assert!(lookup_route("vscreen.act").is_some());
        assert!(lookup_route("android.sandbox.exec").is_some());
        assert!(lookup_route("android.browser.search").is_some());
        assert!(lookup_route("android.unknown").is_none());

        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-cua-adb-test-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");

        let orig_path = std::env::var_os("PATH");
        // Case 1: adb missing -> NOT_SUPPORTED_ON_HOST
        std::env::set_var("HA_ADB_BIN", tmp.join("missing-adb"));
        std::env::set_var("PATH", &tmp);
        let st_missing = handle_route(lookup_route("android.status").expect("route"), json!({}), false, "macos")
            .await
            .expect("status");
        assert_eq!(st_missing["available"], false);
        assert_eq!(st_missing["reason"], "NOT_SUPPORTED_ON_HOST");
        let err_missing = handle_route(lookup_route("vscreen.create").expect("route"), json!({}), false, "macos")
            .await
            .expect_err("must fail honestly");
        assert_eq!(err_missing.code, ERR_NOT_SUPPORTED_ON_HOST);
        assert!(err_missing.message.contains("vscreen.create"));

        // Case 2: adb present, 0 devices -> ANDROID_DEVICE_NOT_CONNECTED
        let adb_empty = make_fake_adb(&tmp, "adb-empty", "#!/bin/sh\necho 'List of devices attached'\necho ''\n");
        std::env::set_var("HA_ADB_BIN", &adb_empty);
        let err_empty = handle_route(
            lookup_route("android.sandbox.exec").expect("route"),
            json!({ "command": "id" }),
            false,
            "macos",
        )
        .await
        .expect_err("must report disconnected");
        assert_eq!(err_empty.code, ERR_ANDROID_DEVICE_NOT_CONNECTED);
        assert!(err_empty.message.contains("android.sandbox.exec"));

        // Case 3: adb present with device -> real shell exec + path guard + dangerous cmd block
        let adb_live = make_fake_adb(
            &tmp,
            "adb-live",
            "#!/bin/sh\nif [ \"$1\" = \"devices\" ]; then\n  echo 'List of devices attached'\n  echo 'emulator-5554\tdevice'\nelse\n  echo \"SHELL:$*\"\nfi\n",
        );
        std::env::set_var("HA_ADB_BIN", &adb_live);
        let exec_res = handle_route(
            lookup_route("android.sandbox.exec").expect("route"),
            json!({ "command": "getprop ro.build.version.release" }),
            false,
            "macos",
        )
        .await
        .expect("exec");
        assert_eq!(exec_res["serial"], "emulator-5554");
        assert!(exec_res["stdout"].as_str().unwrap_or("").contains("getprop"));

        assert!(handle_route(
            lookup_route("android.sandbox.exec").expect("route"),
            json!({ "command": "rm -rf /" }),
            false,
            "macos",
        )
        .await
        .is_err());

        for bad_path in [
            "/etc/passwd",
            "/sdcard2/secret",
            "/storage/emulated/01/secret",
            "/sdcard/'; id #",
            "/sdcard/ok\nid",
            "/sdcard/ok\rid",
            "/sdcard/../etc/passwd",
        ] {
            assert!(
                handle_route(
                    lookup_route("android.storage_read").expect("route"),
                    json!({ "path": bad_path }),
                    false,
                    "macos",
                )
                .await
                .is_err(),
                "must reject unsafe Android storage path: {bad_path:?}"
            );
        }
        assert!(validate_android_storage_path("/sdcard").is_ok());
        assert!(validate_android_storage_path("/sdcard/Download/a.txt").is_ok());
        assert!(validate_android_storage_path("/storage/emulated/0").is_ok());
        assert!(validate_android_storage_path("/storage/emulated/0/Download/a.txt").is_ok());

        let bridge_err = handle_route(
            lookup_route("android.a11y.action").expect("route"),
            json!({ "action": "tap" }),
            false,
            "macos",
        )
        .await
        .expect_err("bridge required");
        assert_eq!(bridge_err.code, ERR_NOT_SUPPORTED_ON_HOST);
        assert!(bridge_err.message.contains("android.a11y.action"));

        // Storage policy read/write persists under dataRoot with honest enforcementSupported=false
        let put_pol = handle_route(
            lookup_route("android.storage_policy").expect("route"),
            json!({ "dataRoot": tmp.display().to_string(), "httpMethod": "PUT", "config": { "maxMb": 512 } }),
            false,
            "macos",
        )
        .await
        .expect("put policy");
        assert_eq!(put_pol["enforcementSupported"], false);
        let get_pol = handle_route(
            lookup_route("android.storage_policy").expect("route"),
            json!({ "dataRoot": tmp.display().to_string() }),
            false,
            "macos",
        )
        .await
        .expect("get policy");
        assert_eq!(get_pol["config"]["maxMb"], 512);

        std::env::remove_var("HA_ADB_BIN");
        match orig_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
