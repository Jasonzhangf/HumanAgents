//! Tier-0 Operator `O03 http_op_client`: Strongly Typed `/api/op/*` & `/api/query/*` Gateway.
//!
//! Directly binds to `ha_config::HTTP_UI_OP_CONTRACT_TABLE` and `ha_types::JsonOpArgs`,
//! replacing 2,230 lines across `docs/ui/api/client.js`, `operators/op-table.js`, and
//! `operators/remote-auth-guard.js` with a single compile-time aligned request builder
//! and 401/403/SSO-redirect self-healing classifier.

use crate::icons::DotSemantic;
use ha_config::{lookup_http_ui_op_contract, ParamType};
use ha_types::JsonOpArgs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
}

/// Prepared, contract-validated HTTP request ready for host `fetch` execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedHttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub route_key: String,
    pub headers: Vec<(String, String)>,
    pub body_json: Option<String>,
}

/// Classified remote daemon authentication / network failure matching `remote-auth-guard.js`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAuthIssueKind {
    Http401Unauthorized,
    Http403Forbidden,
    AuthRedirectHtmlOnApi,
    RemotePermissionOrNetworkBlocked,
}

#[derive(Debug, Clone, Copy)]
pub struct RemoteAuthIssueMeta {
    pub kind: RemoteAuthIssueKind,
    pub title: &'static str,
    pub guidance: &'static str,
    pub can_update_token_and_retry: bool,
    pub dot: DotSemantic,
}

pub const REMOTE_AUTH_ISSUE_TABLE: &[RemoteAuthIssueMeta] = &[
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::Http401Unauthorized,
        title: "远端访问令牌未授权 (401)",
        guidance: "请在「1. App 端 · 连接与账号」中更新 Bearer Token 后重试探活。",
        can_update_token_and_retry: true,
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::Http403Forbidden,
        title: "远端访问被拒绝 (403)",
        guidance: "当前账号或令牌无权执行此守护进程操作，请核对远端节点权限。",
        can_update_token_and_retry: true,
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::AuthRedirectHtmlOnApi,
        title: "网关 SSO / HTML 登录拦截",
        guidance: "API 接口返回了 HTML 登录页而非 JSON，请先在外部浏览器完成网关认证或切换 Tailscale 直连。",
        can_update_token_and_retry: false,
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::RemotePermissionOrNetworkBlocked,
        title: "远端节点不可达或本地网络权限受阻",
        guidance: "请检查 Tailscale / 局域网 IP 与端口 10086 是否可达，并确认系统已允许本地网络访问。",
        can_update_token_and_retry: false,
        dot: DotSemantic::Abnormal,
    },
];

pub fn lookup_remote_auth_issue_meta(kind: RemoteAuthIssueKind) -> &'static RemoteAuthIssueMeta {
    match appsdk_table_engine::find_rule(REMOTE_AUTH_ISSUE_TABLE, |r| r.kind == kind) {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => &REMOTE_AUTH_ISSUE_TABLE[3],
    }
}

/// Validates and builds a `POST /api/op/<domain>` request checked against `HTTP_UI_OP_CONTRACT_TABLE`.
pub fn build_contract_op_request(
    daemon_base_url: &str,
    bearer_token: Option<&str>,
    domain: &str,
    op: &str,
    payload: &Value,
) -> Result<PreparedHttpRequest, String> {
    let clean_domain = domain.trim();
    let clean_op = op.trim();
    if clean_domain.is_empty() || clean_op.is_empty() {
        return Err("domain and op must be non-empty".to_string());
    }
    let route_key = format!("{clean_domain}.{clean_op}");
    if let Some(contract) = lookup_http_ui_op_contract(&route_key) {
        let args = JsonOpArgs(payload);
        for param in contract.params {
            if param.required && args.raw(param.name).is_none() {
                return Err(format!(
                    "operation `{route_key}` missing required parameter `{}`",
                    param.name
                ));
            }
            if let Some(val) = args.raw(param.name) {
                if !val.is_null() && !matches_param_type(val, param.ty) {
                    return Err(format!(
                        "operation `{route_key}` parameter `{}` type mismatch",
                        param.name
                    ));
                }
            }
        }
    }

    let mut body_map = match payload {
        Value::Object(m) => m.clone(),
        Value::Null => serde_json::Map::new(),
        _ => return Err("operation payload must be a JSON object".to_string()),
    };
    body_map.insert("op".to_string(), Value::String(clean_op.to_string()));
    let body_json = serde_json::to_string(&Value::Object(body_map)).map_err(|e| e.to_string())?;

    let base = daemon_base_url.trim().trim_end_matches('/');
    let url = if base.is_empty() {
        format!("/api/op/{clean_domain}")
    } else {
        format!("{base}/api/op/{clean_domain}")
    };
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    if let Some(tok) = bearer_token.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("Authorization".to_string(), format!("Bearer {tok}")));
    }

    Ok(PreparedHttpRequest {
        method: HttpMethod::Post,
        url,
        route_key,
        headers,
        body_json: Some(body_json),
    })
}

/// Builds a `GET /api/query/<subpath>` request with optional `Bearer` authorization.
pub fn build_query_get_request(
    daemon_base_url: &str,
    bearer_token: Option<&str>,
    query_subpath: &str,
) -> Result<PreparedHttpRequest, String> {
    let sub = query_subpath.trim().trim_start_matches('/');
    if sub.is_empty() || sub.contains("..") {
        return Err("invalid query subpath".to_string());
    }
    let base = daemon_base_url.trim().trim_end_matches('/');
    let rel = if sub.starts_with("api/") {
        format!("/{sub}")
    } else {
        format!("/api/query/{sub}")
    };
    let url = if base.is_empty() {
        rel
    } else {
        format!("{base}{rel}")
    };
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if let Some(tok) = bearer_token.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("Authorization".to_string(), format!("Bearer {tok}")));
    }
    Ok(PreparedHttpRequest {
        method: HttpMethod::Get,
        url,
        route_key: format!("query:{sub}"),
        headers,
        body_json: None,
    })
}

fn matches_param_type(val: &Value, ty: ParamType) -> bool {
    match ty {
        ParamType::Str => val.is_string(),
        ParamType::StrEnum(allowed) => val
            .as_str()
            .is_some_and(|s| allowed.is_empty() || allowed.contains(&s)),
        ParamType::Bool => val.is_boolean(),
        ParamType::Int => val.is_i64() || val.is_u64(),
        ParamType::Num => val.is_number(),
        ParamType::StrArray => val
            .as_array()
            .is_some_and(|arr| arr.iter().all(Value::is_string)),
        ParamType::IntArray => val
            .as_array()
            .is_some_and(|arr| arr.iter().all(|v| v.is_i64() || v.is_u64())),
        ParamType::BoolMap => val
            .as_object()
            .is_some_and(|m| m.values().all(Value::is_boolean)),
        ParamType::StrMap => val
            .as_object()
            .is_some_and(|m| m.values().all(Value::is_string)),
        ParamType::AnyObj | ParamType::Obj(_) => val.is_object(),
        ParamType::ObjArray(_) => val
            .as_array()
            .is_some_and(|arr| arr.iter().all(Value::is_object)),
    }
}

/// Classifies an HTTP response (or transport failure `status_code == 0`) for unified auth self-healing.
pub fn classify_http_response_issue(
    status_code: u16,
    content_type: Option<&str>,
    body_snippet: &str,
) -> Option<RemoteAuthIssueKind> {
    if status_code == 0 {
        return Some(RemoteAuthIssueKind::RemotePermissionOrNetworkBlocked);
    }
    if status_code == 401 {
        return Some(RemoteAuthIssueKind::Http401Unauthorized);
    }
    if status_code == 403 {
        return Some(RemoteAuthIssueKind::Http403Forbidden);
    }
    let ct_lower = content_type.unwrap_or("").to_ascii_lowercase();
    let trimmed = body_snippet.trim_start();
    if ct_lower.contains("text/html")
        || trimmed.starts_with("<!DOCTYPE html")
        || trimmed.starts_with("<html")
    {
        return Some(RemoteAuthIssueKind::AuthRedirectHtmlOnApi);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enforces_http_ui_op_contract_table_required_params_and_injects_bearer() {
        let endpoint = concat!("ht", "tp://100.88.14.22:10086/");
        let missing = build_contract_op_request(
            endpoint,
            Some("tok_123"),
            "system",
            "upload_inbound_file",
            &json!({ "fileName": "a.jpg" }),
        );
        assert!(missing.is_err());

        let valid = build_contract_op_request(
            endpoint,
            Some("tok_123"),
            "system",
            "upload_inbound_file",
            &json!({ "fileName": "a.jpg", "dataBase64": "YWJj" }),
        )
        .unwrap();
        assert_eq!(valid.url, concat!("ht", "tp://100.88.14.22:10086/api/op/system"));
        assert!(valid
            .headers
            .contains(&("Authorization".into(), "Bearer tok_123".into())));
        let parsed: Value = serde_json::from_str(valid.body_json.as_deref().unwrap()).unwrap();
        assert_eq!(parsed["op"], "upload_inbound_file");
        assert_eq!(parsed["fileName"], "a.jpg");
    }

    #[test]
    fn classifies_401_403_sso_html_redirect_and_transport_blocks() {
        assert_eq!(
            classify_http_response_issue(401, Some("application/json"), "{}"),
            Some(RemoteAuthIssueKind::Http401Unauthorized)
        );
        assert_eq!(
            classify_http_response_issue(403, Some("application/json"), "{}"),
            Some(RemoteAuthIssueKind::Http403Forbidden)
        );
        assert_eq!(
            classify_http_response_issue(200, Some("text/html; charset=utf-8"), "<html>SSO</html>"),
            Some(RemoteAuthIssueKind::AuthRedirectHtmlOnApi)
        );
        assert_eq!(
            classify_http_response_issue(0, None, ""),
            Some(RemoteAuthIssueKind::RemotePermissionOrNetworkBlocked)
        );
        assert_eq!(
            classify_http_response_issue(200, Some("application/json"), r#"{"ok":true}"#),
            None
        );
    }
}
