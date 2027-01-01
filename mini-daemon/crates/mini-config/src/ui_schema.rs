//! Canonical 23-key `ha-ui` schema endpoint payload (`GET /api/system/ui-schema`).
//! Embeds static schema metadata (zero secrets, zero host paths) so `ha_ui.wasm`
//! bootstraps cleanly against `mini-daemon` without legacy `ha-*` dependencies.

use serde_json::Value;

const UI_SCHEMA_DEFAULTS_JSON: &str = include_str!("../data/ui_schema_defaults.json");

/// Build the full 23-key `GET /api/system/ui-schema` JSON payload expected by `ha-ui`.
pub fn build_ha_ui_schema_value() -> Value {
    let mut val: Value = serde_json::from_str(UI_SCHEMA_DEFAULTS_JSON)
        .unwrap_or_else(|_| serde_json::json!({ "ok": true, "schemaVersion": 1 }));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("ok".to_string(), Value::Bool(true));
        obj.entry("schemaVersion".to_string())
            .or_insert_with(|| Value::Number(1.into()));
    }
    val
}
