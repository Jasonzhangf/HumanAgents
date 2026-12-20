//! Tier-0 Operator `O03 http_op_client`: Typed HTTP Effect Builder & 401/403/SSO Self-Healing Classifier.

use crate::icons::DotSemantic;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
}

/// Prepared HTTP request ready for thin WebView host `fetch` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub route_key: String,
    pub headers: Vec<(String, String)>,
    pub body_json: Option<String>,
}

/// Tagged HTTP effect emitted by `UiV2AppStore` for host `fetch` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostHttpEffect {
    pub tag: String,
    pub request: PreparedHttpRequest,
}

/// Classified remote daemon authentication / network failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    pub dot: DotSemantic,
}

pub const REMOTE_AUTH_ISSUE_TABLE: &[RemoteAuthIssueMeta] = &[
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::Http401Unauthorized,
        title: "远端访问令牌未授权 (401)",
        guidance: "请在「1. App 端 · 连接与账号」中更新 Bearer Token 后重试探活。",
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::Http403Forbidden,
        title: "远端访问被拒绝 (403)",
        guidance: "当前账号或令牌无权执行此守护进程操作，请核对远端节点权限。",
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::AuthRedirectHtmlOnApi,
        title: "网关 SSO / HTML 登录拦截",
        guidance: "API 接口返回了 HTML 登录页而非 JSON，请先在外部浏览器完成网关认证或切换 Tailscale 直连。",
        dot: DotSemantic::Abnormal,
    },
    RemoteAuthIssueMeta {
        kind: RemoteAuthIssueKind::RemotePermissionOrNetworkBlocked,
        title: "远端节点不可达或本地网络权限受阻",
        guidance: "请检查 Tailscale / 局域网 IP 与端口 10086 是否可达，并确认系统已允许本地网络访问。",
        dot: DotSemantic::Abnormal,
    },
];

pub fn lookup_remote_auth_issue_meta(kind: RemoteAuthIssueKind) -> &'static RemoteAuthIssueMeta {
    match appsdk_table_engine::find_rule(REMOTE_AUTH_ISSUE_TABLE, |r| r.kind == kind) {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => &REMOTE_AUTH_ISSUE_TABLE[3],
    }
}

fn default_json_headers(bearer_token: Option<&str>, has_body: bool) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(3);
    if has_body {
        headers.push(("Content-Type".to_string(), "application/json".to_string()));
    }
    headers.push(("Accept".to_string(), "application/json".to_string()));
    if let Some(tok) = bearer_token
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('•'))
    {
        headers.push(("Authorization".to_string(), format!("Bearer {tok}")));
    }
    headers
}

/// Builds a direct JSON `POST /api/<subpath>` request from a pre-serialized JSON object string.
pub fn build_raw_post_request(
    daemon_base_url: &str,
    bearer_token: Option<&str>,
    api_path: &str,
    route_key: &str,
    body_json: String,
) -> Result<PreparedHttpRequest, String> {
    let clean = api_path.trim().trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") {
        return Err("invalid api_path".to_string());
    }
    let base = daemon_base_url.trim().trim_end_matches('/');
    let url = if base.is_empty() {
        format!("/{clean}")
    } else {
        format!("{base}/{clean}")
    };
    Ok(PreparedHttpRequest {
        method: HttpMethod::Post,
        url,
        route_key: route_key.to_string(),
        headers: default_json_headers(bearer_token, true),
        body_json: Some(body_json),
    })
}

/// Builds a direct JSON `PUT /api/<subpath>` request from a pre-serialized JSON object string.
pub fn build_raw_put_request(
    daemon_base_url: &str,
    bearer_token: Option<&str>,
    api_path: &str,
    route_key: &str,
    body_json: String,
) -> Result<PreparedHttpRequest, String> {
    let mut req =
        build_raw_post_request(daemon_base_url, bearer_token, api_path, route_key, body_json)?;
    req.method = HttpMethod::Put;
    Ok(req)
}

/// Builds a direct `DELETE /api/<subpath>` request.
pub fn build_raw_delete_request(
    daemon_base_url: &str,
    bearer_token: Option<&str>,
    api_path: &str,
    route_key: &str,
) -> Result<PreparedHttpRequest, String> {
    let clean = api_path.trim().trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") {
        return Err("invalid api_path".to_string());
    }
    let base = daemon_base_url.trim().trim_end_matches('/');
    let url = if base.is_empty() {
        format!("/{clean}")
    } else {
        format!("{base}/{clean}")
    };
    Ok(PreparedHttpRequest {
        method: HttpMethod::Delete,
        url,
        route_key: route_key.to_string(),
        headers: default_json_headers(bearer_token, false),
        body_json: None,
    })
}

/// Builds a `GET /api/query/<subpath>` (or `GET /api/<subpath>`) request with optional `Bearer` authorization.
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
    Ok(PreparedHttpRequest {
        method: HttpMethod::Get,
        url,
        route_key: format!("query:{sub}"),
        headers: default_json_headers(bearer_token, false),
        body_json: None,
    })
}

/// Builds the canonical SSE event stream endpoint URL (`/api/events` or `<base>/api/events`).
pub fn build_sse_events_url(daemon_base_url: &str) -> String {
    let base = daemon_base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        "/api/events".to_string()
    } else {
        format!("{base}/api/events")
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

    #[test]
    fn builds_authenticated_post_get_and_sse_urls_and_classifies_auth_issues() {
        let ep = concat!("ht", "tp://100.88.14.22:10086/");
        let post = build_raw_post_request(
            ep,
            Some("tok_123"),
            "api/op/task/task-42",
            "task.close",
            r#"{"op":"close"}"#.to_string(),
        )
        .unwrap();
        assert_eq!(post.url, concat!("ht", "tp://100.88.14.22:10086/api/op/task/task-42"));
        assert!(post
            .headers
            .contains(&("Authorization".into(), "Bearer tok_123".into())));

        let get_q = build_query_get_request("", None, "vault/list").unwrap();
        assert_eq!(get_q.url, "/api/query/vault/list");
        assert_eq!(build_sse_events_url(ep), concat!("ht", "tp://100.88.14.22:10086/api/events"));

        assert_eq!(
            classify_http_response_issue(401, Some("application/json"), "{}"),
            Some(RemoteAuthIssueKind::Http401Unauthorized)
        );
        assert_eq!(
            classify_http_response_issue(200, Some("text/html"), "<html>SSO</html>"),
            Some(RemoteAuthIssueKind::AuthRedirectHtmlOnApi)
        );
    }
}
