//! Unified Operation & Event Registry projection.
//!
//! This module is a zero-copy-of-facts projection: the authoritative declarations remain
//! `OPERATION_CONTRACT_TABLE`, `HTTP_UI_OP_CONTRACT_TABLE`, `ACP_OP_CONTRACT_TABLE`, and
//! `RUNTIME_EVENTS_TABLE`. It merges every canonical operation name, alias, model surface,
//! HTTP-UI surface, and ACP surface into one registry identity, and exports one schema payload
//! consumed by `/api/system/ui-schema` and the frontend.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::ontology_table::{lookup_runtime_window_event, RUNTIME_EVENTS_TABLE};
use crate::route_permission_table::ROUTE_PERMISSION_MATRIX_TABLE;
use crate::tool_display_table::TOOL_DISPLAY_TABLE;
use crate::op_contract_table::{
    AcpOpContractRow, HttpUiOpContractRow, OpBackend, OpContractRow, OpExecClass, TurnExitMode,
    ACP_OP_CONTRACT_TABLE, HTTP_UI_OP_CONTRACT_TABLE, OPERATION_CONTRACT_TABLE,
};

fn backend_name(backend: OpBackend) -> &'static str {
    match backend {
        OpBackend::WorkspaceToolOp => "workspace_tool_op",
        OpBackend::KernelRuntime => "kernel_runtime",
    }
}

fn exec_class_name(exec_class: OpExecClass) -> &'static str {
    match exec_class {
        OpExecClass::PureReadonly => "pure_readonly",
        OpExecClass::ReadQuery => "read_query",
        OpExecClass::Mutating => "mutating",
    }
}

fn turn_exit_name(turn_exit: TurnExitMode) -> &'static str {
    match turn_exit {
        TurnExitMode::Continue => "continue",
        TurnExitMode::EndTurnAlways => "end_turn_always",
        TurnExitMode::EndTurnWhenSelfTask => "end_turn_when_self_task",
    }
}

fn model_row_json(row: &OpContractRow) -> Value {
    json!({
        "exposeToModel": row.expose_to_model,
        "requiresActiveCeoNode": row.requires_active_ceo_node,
        "backend": backend_name(row.backend),
        "execClass": exec_class_name(row.exec_class),
        "turnExit": turn_exit_name(row.turn_exit),
        "roleMask": row.roles.0,
        "permission": {
            "actor": row.permission.actor,
            "additionalActors": row.permission.additional_actors,
            "guard": row.permission.guard,
            "source": row.permission.source,
        },
        "description": row.description,
        "params": crate::compile_param_schema(row.params),
    })
}

fn http_row_json(row: &HttpUiOpContractRow) -> Value {
    json!({
        "route": row.route,
        "guard": row.guard,
        "source": row.source,
        "params": crate::compile_param_schema(row.params),
    })
}

fn acp_row_json(row: &AcpOpContractRow) -> Value {
    json!({
        "method": row.method,
        "readOnly": row.read_only,
        "guard": row.guard,
        "source": row.source,
        "params": crate::compile_param_schema(row.params),
    })
}

fn ensure_entry<'a>(
    entries: &'a mut BTreeMap<String, Map<String, Value>>,
    id: &str,
) -> &'a mut Map<String, Value> {
    entries.entry(id.to_string()).or_insert_with(|| {
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id.to_string()));
        obj.insert("aliases".into(), Value::Array(Vec::new()));
        obj.insert("surfaces".into(), Value::Array(Vec::new()));
        obj.insert("modelTool".into(), Value::Null);
        obj.insert("httpUi".into(), Value::Array(Vec::new()));
        obj.insert("acp".into(), Value::Array(Vec::new()));
        obj
    })
}

fn push_surface(obj: &mut Map<String, Value>, surface: &str) {
    let Some(Value::Array(items)) = obj.get_mut("surfaces") else {
        return;
    };
    if !items.iter().any(|v| v.as_str() == Some(surface)) {
        items.push(Value::String(surface.to_string()));
    }
}

fn push_array(obj: &mut Map<String, Value>, key: &str, value: Value) {
    if let Some(Value::Array(items)) = obj.get_mut(key) {
        items.push(value);
    }
}

/// Build the canonical operation registry by identity-merging all operation surfaces.
/// Each canonical name appears exactly once even when exposed through model, HTTP-UI, and ACP.
pub fn build_operation_registry() -> Vec<Map<String, Value>> {
    let mut entries: BTreeMap<String, Map<String, Value>> = BTreeMap::new();

    for row in OPERATION_CONTRACT_TABLE {
        let obj = ensure_entry(&mut entries, row.name);
        push_surface(obj, "model");
        obj.insert("modelTool".into(), model_row_json(row));
        if let Some(Value::Array(aliases)) = obj.get_mut("aliases") {
            for alias in row.aliases {
                if !aliases.iter().any(|v| v.as_str() == Some(*alias)) {
                    aliases.push(Value::String((*alias).to_string()));
                }
            }
        }
    }
    for row in HTTP_UI_OP_CONTRACT_TABLE {
        let obj = ensure_entry(&mut entries, row.route);
        push_surface(obj, "httpUi");
        push_array(obj, "httpUi", http_row_json(row));
    }
    for row in ACP_OP_CONTRACT_TABLE {
        let obj = ensure_entry(&mut entries, row.method);
        push_surface(obj, "acp");
        push_array(obj, "acp", acp_row_json(row));
    }

    entries.into_values().collect()
}

fn event_row_json(row: &crate::ontology_table::RuntimeEventRow) -> Value {
    json!({
        "event": row.event,
        "mode": row.mode,
        "producer": row.producer,
        "consumer": row.consumer,
        "targetOp": row.target_op,
        "coalesce": row.coalesce,
        "onFailure": row.on_failure,
        "bumpsTasksVersion": row.bumps_tasks_version,
        "uiDeltaAction": row.ui_delta_action,
        "uiWindowEvent": lookup_runtime_window_event(row.event),
        "source": row.source,
    })
}

/// Export the unified Operation & Event Registry consumed by `/api/system/ui-schema`.
pub fn export_operation_registry_json() -> Value {
    let operations = build_operation_registry();
    let events: Vec<Value> = RUNTIME_EVENTS_TABLE.iter().map(event_row_json).collect();
    let tool_display: Vec<Value> = TOOL_DISPLAY_TABLE
        .iter()
        .map(|r| {
            json!({
                "name": r.name,
                "label": r.label,
                "fileIoKind": r.file_io_kind,
                "summaryKind": r.summary_kind,
            })
        })
        .collect();
    let permissions: Vec<Value> = ROUTE_PERMISSION_MATRIX_TABLE
        .iter()
        .map(|r| {
            json!({
                "actor": r.actor,
                "channel": r.channel,
                "target": r.target,
                "effect": r.effect,
                "guard": r.guard,
            })
        })
        .collect();
    json!({
        "schemaVersion": 1,
        "counts": {
            "operations": operations.len(),
            "modelTools": OPERATION_CONTRACT_TABLE.len(),
            "httpUiOps": HTTP_UI_OP_CONTRACT_TABLE.len(),
            "acpMethods": ACP_OP_CONTRACT_TABLE.len(),
            "permissions": permissions.len(),
            "toolDisplay": tool_display.len(),
            "events": events.len(),
        },
        "operations": operations,
        "permissions": permissions,
        "toolDisplay": tool_display,
        "events": events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_contains_every_declared_operation_and_event_once() {
        let registry = export_operation_registry_json();
        let operations = registry["operations"].as_array().expect("operations array");
        let events = registry["events"].as_array().expect("events array");
        assert_eq!(events.len(), RUNTIME_EVENTS_TABLE.len());
        assert_eq!(registry["permissions"].as_array().unwrap().len(), ROUTE_PERMISSION_MATRIX_TABLE.len());

        let mut ids = BTreeSet::new();
        for op in operations {
            let id = op["id"].as_str().expect("id");
            assert!(ids.insert(id.to_string()), "duplicate registry id {id}");
        }
        for row in OPERATION_CONTRACT_TABLE {
            assert!(ids.contains(row.name), "missing model tool {}", row.name);
        }
        for row in HTTP_UI_OP_CONTRACT_TABLE {
            assert!(ids.contains(row.route), "missing http-ui op {}", row.route);
        }
        for row in ACP_OP_CONTRACT_TABLE {
            assert!(ids.contains(row.method), "missing acp method {}", row.method);
        }
    }

    #[test]
    fn registry_merges_shared_identity_across_surfaces() {
        let operations = build_operation_registry();
        let close = operations
            .iter()
            .find(|op| op.get("id").and_then(Value::as_str) == Some("task.close"))
            .expect("task.close registry entry");
        let surfaces = close["surfaces"].as_array().unwrap();
        assert!(surfaces.iter().any(|s| s == "model"));
        assert!(surfaces.iter().any(|s| s == "httpUi"));
        assert!(close["modelTool"].is_object());
        assert_eq!(close["httpUi"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn registry_aliases_are_unique_and_do_not_shadow_canonical_ids() {
        let operations = build_operation_registry();
        let ids: BTreeSet<&str> = operations
            .iter()
            .filter_map(|op| op.get("id").and_then(Value::as_str))
            .collect();
        let mut aliases = BTreeSet::new();
        for op in &operations {
            let id = op.get("id").and_then(Value::as_str).unwrap_or("");
            for alias in op.get("aliases").and_then(Value::as_array).into_iter().flatten() {
                let alias = alias.as_str().unwrap_or("");
                assert!(!ids.contains(alias), "alias {alias} shadows canonical id {id}");
                assert!(aliases.insert(alias.to_string()), "alias {alias} declared twice");
            }
        }
    }
}
