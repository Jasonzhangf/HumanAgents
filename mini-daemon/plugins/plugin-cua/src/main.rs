//! Plane 8 — Desktop CUA Sidecar: `plugin-cua`.
//!
//! Real macOS `/usr/bin/codesign` Developer ID check plus AX / `screencapture` /
//! virtual-screen status probes guarded behind non-hermetic mode (Fail-Closed when
//! unsigned/ad-hoc/missing cert or TCC denied).

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, opt_str, run_cli_capture, run_sidecar_server, FnSidecarService,
    RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

async fn check_macos_signing(target_path: Option<&str>) -> Value {
    let binary = target_path
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());

    if !cfg!(target_os = "macos") {
        return json!({
            "ok": true,
            "platform": std::env::consts::OS,
            "developerIdSigned": false,
            "failClosedFallback": true,
            "fallbackReason": "non_macos_platform",
            "target": binary.as_ref().map(|p| p.display().to_string()),
        });
    }

    let Some(path) = binary else {
        return json!({
            "ok": false,
            "platform": "macos",
            "developerIdSigned": false,
            "failClosedFallback": true,
            "fallbackReason": "target_binary_unknown",
        });
    };

    let path_str = path.display().to_string();
    match run_cli_capture(Path::new("/usr/bin/codesign"), &["-dv", "--verbose=4", &path_str], 5_000).await {
        Ok((ok, _, stdout, stderr)) => {
            let info = format!("{stdout}\n{stderr}");
            let is_adhoc = info.contains("Signature=adhoc");
            let has_developer_id = info.contains("Developer ID Application:");
            let fail_closed = !ok || is_adhoc || !has_developer_id;
            let reason = if !ok {
                "unsigned_or_codesign_failed"
            } else if is_adhoc {
                "adhoc_signature_forbidden"
            } else if !has_developer_id {
                "missing_developer_id_cert"
            } else {
                "ok"
            };
            json!({
                "ok": true,
                "platform": "macos",
                "target": path_str,
                "codesignExitOk": ok,
                "isAdhoc": is_adhoc,
                "developerIdSigned": has_developer_id,
                "failClosedFallback": fail_closed,
                "fallbackReason": reason,
            })
        }
        Err(err) => json!({
            "ok": false,
            "platform": "macos",
            "target": path_str,
            "developerIdSigned": false,
            "failClosedFallback": true,
            "fallbackReason": err.message,
        }),
    }
}

async fn probe_desktop_capabilities(hermetic: bool) -> Value {
    if hermetic || !cfg!(target_os = "macos") {
        return json!({
            "accessibilityAvailable": false,
            "screencaptureAvailable": false,
            "virtualScreenReady": false,
            "mode": if hermetic { "hermetic" } else { "non_macos" },
        });
    }
    let screencap_exists = Path::new("/usr/sbin/screencapture").is_file();
    let ax_probe = run_cli_capture(
        Path::new("/usr/bin/osascript"),
        &["-e", "tell application \"System Events\" to get UI elements enabled"],
        3_000,
    )
    .await;
    let ax_ok = matches!(ax_probe, Ok((true, _, ref out, _)) if out.trim() == "true");
    json!({
        "accessibilityAvailable": ax_ok,
        "screencaptureAvailable": screencap_exists,
        "virtualScreenReady": screencap_exists && ax_ok,
        "mode": "macos_probe",
    })
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let hermetic = is_hermetic_mode(&params, ctx);
    let mode = ctx.rehearsal_mode.as_deref().unwrap_or(if hermetic { "hermetic" } else { "fail_closed_probe" });

    match method {
        "cua.status" => Ok(json!({
            "ok": true,
            "plugin": "cua",
            "pluginVersion": version,
            "mode": mode,
            "rehearsalMode": ctx.rehearsal_mode,
            "probes": probe_desktop_capabilities(hermetic).await,
        })),
        "cua.vscreen_status" => Ok(json!({
            "ok": true,
            "plugin": "cua",
            "pluginVersion": version,
            "mode": mode,
            "virtualScreen": probe_desktop_capabilities(hermetic).await,
        })),
        "cua.signing_check" => Ok(check_macos_signing(opt_str(&params, "targetPath")).await),
        "cua.observe" => Ok(json!({
            "ok": true,
            "pluginVersion": version,
            "mode": mode,
            "observation": {
                "windows": [],
                "focusedApp": Value::Null,
                "dryRun": hermetic,
            },
        })),
        "cua.act" => {
            let action = opt_str(&params, "action").unwrap_or("noop");
            let signing = check_macos_signing(opt_str(&params, "targetPath")).await;
            let fail_closed = signing.get("failClosedFallback").and_then(Value::as_bool).unwrap_or(true);
            if fail_closed && !hermetic {
                return Err(RpcServiceError::new(
                    -32020,
                    format!(
                        "cua.act fail-closed: {}",
                        signing.get("fallbackReason").and_then(Value::as_str).unwrap_or("unsigned")
                    ),
                ));
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "action": action,
                "dryRun": hermetic,
                "signing": signing,
            }))
        }
        other => Err(RpcServiceError::method_not_found("plugin-cua", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-cua",
        "0.1.0",
        PluginKind::Tool,
        PluginRiskTier::High,
        vec!["cua.status", "cua.observe", "cua.act", "cua.signing_check", "cua.vscreen_status"],
        vec!["cua.status", "cua.observe", "cua.act", "cua.signing_check", "cua.vscreen_status"],
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_method(method, params, ctx, &ver).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;
    use std::sync::Arc;

    #[tokio::test]
    async fn cua_signing_vscreen_and_fail_closed_act() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let signing = handle_method("cua.signing_check", json!({}), &ctx, "0.1.0").await.expect("signing");
        assert!(signing.get("developerIdSigned").is_some());
        let vs = handle_method("cua.vscreen_status", json!({}), &ctx, "0.1.0").await.expect("vscreen");
        assert_eq!(vs["ok"].as_bool(), Some(true));
        let act = handle_method("cua.act", json!({ "action": "click" }), &ctx, "0.1.0").await.expect("act");
        assert_eq!(act["dryRun"].as_bool(), Some(true));
    }
}
