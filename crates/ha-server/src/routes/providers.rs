use crate::AppState;
use axum::extract::State;
use axum::Json;
use serde_json::Value;

pub async fn get_providers(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_pool_config())
}

pub async fn get_providers_health(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_health_report())
}

