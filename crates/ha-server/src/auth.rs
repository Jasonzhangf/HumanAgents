use crate::AppState;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Identity context attached to every incoming HTTP / ACP request.
/// MVP populates this passively without rejecting requests; future encrypted/token
/// auth policies enforce verification and scope checks at this exact seam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestIdentity {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_node_id: Option<String>,
    pub bearer_present: bool,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AuthError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        (
            self.status,
            axum::Json(json!({
                "ok": false,
                "error": self.message,
                "code": self.code,
            })),
        )
            .into_response()
    }
}

/// Pluggable authentication & authorization boundary for the headless Daemon.
pub trait AuthPolicy: Send + Sync {
    /// Advertised ACP / meta authMethods descriptors (empty in MVP allow-all mode).
    fn auth_methods(&self) -> Vec<Value>;

    /// Extracts and verifies caller identity from transport headers.
    fn authenticate(&self, headers: &HeaderMap) -> Result<RequestIdentity, AuthError>;

    /// Checks whether `identity` may perform `action` on `resource`.
    fn authorize(
        &self,
        identity: &RequestIdentity,
        action: &str,
        resource: &str,
    ) -> Result<(), AuthError>;
}

/// MVP default policy: extracts optional identity headers for audit/tracing and permits all requests.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPolicy;

impl AuthPolicy for AllowAllPolicy {
    fn auth_methods(&self) -> Vec<Value> {
        Vec::new()
    }

    fn authenticate(&self, headers: &HeaderMap) -> Result<RequestIdentity, AuthError> {
        let principal_id = headers
            .get("x-ha-principal")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("local-owner")
            .to_string();
        let source_node_id = headers
            .get("x-ha-node-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let bearer_present = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_start().starts_with("Bearer "))
            .unwrap_or(false);
        Ok(RequestIdentity {
            principal_id,
            source_node_id,
            bearer_present,
            scopes: vec!["*".to_string()],
        })
    }

    fn authorize(
        &self,
        _identity: &RequestIdentity,
        _action: &str,
        _resource: &str,
    ) -> Result<(), AuthError> {
        Ok(())
    }
}

fn apply_cors_headers(headers: &mut HeaderMap) {
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PATCH, PUT, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Content-Type, Authorization, X-HA-Node-Id, X-HA-Principal, Last-Event-ID",
        ),
    );
    headers.insert(
        HeaderName::from_static("access-control-expose-headers"),
        HeaderValue::from_static("X-HA-Api-Version, X-HA-Daemon-Version"),
    );
}

/// Unified ingress middleware: CORS preflight + AuthPolicy authentication + RequestIdentity injection.
pub async fn cors_and_auth_middleware(
    State(st): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    }

    let identity = match st.auth.authenticate(req.headers()) {
        Ok(id) => id,
        Err(err) => {
            let mut resp = err.into_response();
            apply_cors_headers(resp.headers_mut());
            return resp;
        }
    };
    let action = req.method().as_str().to_string();
    let resource = req.uri().path().to_string();
    if let Err(err) = st.auth.authorize(&identity, &action, &resource) {
        let mut resp = err.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    }

    let is_read_only_method = matches!(
        req.method(),
        &Method::GET | &Method::HEAD | &Method::OPTIONS
    );
    let is_daemon_control_path = resource.starts_with("/api/daemon/");
    if !st.runtime.is_boot_recovery_ready() && !is_read_only_method && !is_daemon_control_path {
        if !st
            .runtime
            .wait_for_boot_recovery(std::time::Duration::from_secs(45))
            .await
        {
            let mut resp = (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({
                    "ok": false,
                    "code": "boot_recovery_in_progress",
                    "booting": true,
                    "bootReady": false,
                    "error": "Daemon is still recovering persisted task journals; please retry in a few seconds.",
                })),
            )
                .into_response();
            apply_cors_headers(resp.headers_mut());
            return resp;
        }
    }

    req.extensions_mut().insert(identity);
    let is_api_path = resource.starts_with("/api/");
    let mut resp = next.run(req).await;
    if is_api_path && resp.status().is_success() && st.runtime.is_boot_recovery_ready() {
        st.runtime.record_successful_request();
    }
    apply_cors_headers(resp.headers_mut());
    resp.headers_mut().insert(
        HeaderName::from_static("x-ha-api-version"),
        HeaderValue::from_static("v1"),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("x-ha-daemon-version"),
        HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    resp
}
