use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn render_surface_html(surface: &str) -> String {
    let res = dispatch(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

#[test]
fn blackbox_stale_approve_400_and_error_banner_ux_over_wasm_abi() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 390,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    let stale_res = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "op:task.approve:task-456e2f08",
            "status_code": 400,
            "content_type": "application/json",
            "body": json!({ "error": "当前任务未处于等待/阻塞审批态" }).to_string()
        }
    }));
    assert_eq!(stale_res["ok"], true);

    let html_after_stale = render_surface_html("c3");
    assert!(
        !html_after_stale.contains("op:task.approve:task-456e2f08"),
        "stream HTML must not leak raw op tag after stale approve HTTP 400: {html_after_stale}"
    );
    assert!(
        !html_after_stale.contains("远端接口"),
        "stream HTML must not show raw '远端接口' error banner: {html_after_stale}"
    );
    assert!(
        !html_after_stale.contains(r#"role="alert""#),
        "stale approve HTTP 400 must not render an alert error banner: {html_after_stale}"
    );
    assert!(
        html_after_stale.contains(r#"data-bop="client:notice:dismiss""#),
        "reconciliation status notice must include a dismiss button: {html_after_stale}"
    );

    let err_res = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "op:task.stop:task-xyz",
            "status_code": 500,
            "content_type": "application/json",
            "body": json!({ "error": "内部调度异常" }).to_string()
        }
    }));
    assert_eq!(err_res["ok"], true);

    let html_after_err = render_surface_html("c3");
    assert!(
        !html_after_err.contains("op:task.stop:task-xyz"),
        "stream HTML must not leak internal tag op:task.stop:task-xyz: {html_after_err}"
    );
    assert!(
        html_after_err.contains("内部调度异常"),
        "stream HTML must retain human-readable error detail: {html_after_err}"
    );
    assert!(
        html_after_err.contains(r#"role="alert""#)
            && html_after_err.contains(r#"data-bop="client:notice:dismiss""#),
        "error banner must have role=alert and dismiss button: {html_after_err}"
    );

    let dismissed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "client",
            "target_id": "notice",
            "op": "dismiss",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    assert_eq!(dismissed["ok"], true);
    let html_after_dismiss = render_surface_html("c3");
    assert!(
        !html_after_dismiss.contains("内部调度异常"),
        "dismissing notice must remove the error banner from stream HTML: {html_after_dismiss}"
    );
}
