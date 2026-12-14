use crate::AppState;
use axum::extract::State;
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;

pub async fn get_providers(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_pool_config())
}

pub async fn post_provider(
    State(st): State<AppState>,
    Json(entry): Json<ha_config::ProviderPoolEntry>,
) -> Response {
    super::json_ok_or_bad_request(st.runtime.upsert_provider_pool_entry(entry))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDefaultsReq {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    #[serde(default)]
    pub subagent_defaults: std::collections::BTreeMap<String, ha_config::SubagentDefaultConfig>,
}

pub async fn post_provider_defaults(
    State(st): State<AppState>,
    Json(req): Json<ProviderDefaultsReq>,
) -> Response {
    let warnings = match st
        .runtime
        .validate_provider_routing_with_probe(
            req.default_provider.as_deref(),
            &req.subagent_defaults,
        )
        .await
    {
        Ok(w) => w,
        Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
    };
    let res = st.runtime.update_provider_defaults(
        req.default_provider,
        req.default_model,
        req.subagent_defaults,
    );
    match res {
        Ok(mut view) => {
            if !warnings.is_empty() {
                if let Some(obj) = view.as_object_mut() {
                    obj.insert("warnings".into(), serde_json::json!(warnings));
                }
            }
            super::json_ok_or_bad_request::<String>(Ok(view))
        }
        Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
    }
}

pub async fn get_providers_health(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_health_report())
}

