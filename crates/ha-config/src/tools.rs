use crate::op_contract_table::{
    lookup_acp_op_contract, lookup_http_ui_op_contract, lookup_op_contract, ParamSpec, ParamType,
    RoleSurfaceMask, ACP_OP_CONTRACT_TABLE, ARCHITECTURAL_PERMISSION_LAW_TABLE,
    HTTP_UI_OP_CONTRACT_TABLE, OPERATION_CONTRACT_TABLE,
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

include!(concat!(env!("OUT_DIR"), "/compiled_op_lists.rs"));

pub fn authorized_tools_for_mask(bit: RoleSurfaceMask) -> &'static [&'static str] {
    match bit {
        RoleSurfaceMask::CEO => TOOLS_CEO,
        RoleSurfaceMask::EXPLICIT => TOOLS_EXPLICIT,
        RoleSurfaceMask::PATROL => TOOLS_PATROL,
        RoleSurfaceMask::IMPLICIT => TOOLS_IMPLICIT,
        RoleSurfaceMask::MEMORY => TOOLS_MEMORY,
        RoleSurfaceMask::AUDITOR => TOOLS_AUDITOR,
        RoleSurfaceMask::SUB_REVIEWER => TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => TOOLS_SUB_WORKER,
        RoleSurfaceMask::DESIGN_AUTHOR => TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => TOOLS_DESIGN_READONLY,
        _ => &[],
    }
}

pub fn model_exposed_tools_for_mask(bit: RoleSurfaceMask) -> &'static [&'static str] {
    match bit {
        RoleSurfaceMask::CEO => MODEL_TOOLS_CEO,
        RoleSurfaceMask::EXPLICIT => MODEL_TOOLS_EXPLICIT,
        RoleSurfaceMask::PATROL => MODEL_TOOLS_PATROL,
        RoleSurfaceMask::IMPLICIT => MODEL_TOOLS_IMPLICIT,
        RoleSurfaceMask::MEMORY => MODEL_TOOLS_MEMORY,
        RoleSurfaceMask::AUDITOR => MODEL_TOOLS_AUDITOR,
        RoleSurfaceMask::SUB_REVIEWER => MODEL_TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => MODEL_TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => MODEL_TOOLS_SUB_WORKER,
        RoleSurfaceMask::DESIGN_AUTHOR => MODEL_TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => MODEL_TOOLS_DESIGN_READONLY,
        _ => &[],
    }
}

pub fn default_allowed_tools(role: ConsoleAgentRole) -> &'static [&'static str] {
    match role {
        ConsoleAgentRole::Ceo => TOOLS_CEO,
        ConsoleAgentRole::Explicit => TOOLS_EXPLICIT,
        ConsoleAgentRole::Patrol => TOOLS_PATROL,
        ConsoleAgentRole::Implicit => TOOLS_IMPLICIT,
        ConsoleAgentRole::Memory => TOOLS_MEMORY,
        ConsoleAgentRole::Auditor => TOOLS_AUDITOR,
    }
}

pub fn read_only_subagent_tools(role: SubagentRole) -> Option<&'static [&'static str]> {
    Some(match role {
        SubagentRole::Reviewer => TOOLS_SUB_REVIEWER,
        SubagentRole::Auditor => TOOLS_SUB_AUDITOR,
        SubagentRole::Worker => TOOLS_SUB_WORKER,
    })
}

pub fn compile_param_schema(params: &[ParamSpec]) -> Value {
    let mut props = Map::with_capacity(params.len());
    let mut required = Vec::new();
    for p in params {
        let mut field = match p.ty {
            ParamType::Str => json!({ "type": "string" }),
            ParamType::Int => json!({ "type": "integer" }),
            ParamType::Num => json!({ "type": "number" }),
            ParamType::Bool => json!({ "type": "boolean" }),
            ParamType::StrEnum(vals) => json!({ "type": "string", "enum": vals }),
            ParamType::StrArray => json!({ "type": "array", "items": { "type": "string" } }),
            ParamType::IntArray => json!({ "type": "array", "items": { "type": "integer" } }),
            ParamType::BoolMap => {
                json!({ "type": "object", "additionalProperties": { "type": "boolean" } })
            }
            ParamType::StrMap => {
                json!({ "type": "object", "additionalProperties": { "type": "string" } })
            }
            ParamType::Obj(sub) => compile_param_schema(sub),
            ParamType::ObjArray(sub) => json!({ "type": "array", "items": compile_param_schema(sub) }),
        };
        if !p.desc.is_empty() {
            if let Some(obj) = field.as_object_mut() {
                obj.insert("description".into(), Value::String(p.desc.into()));
            }
        }
        props.insert(p.name.into(), field);
        if p.required {
            required.push(Value::String(p.name.into()));
        }
    }
    let mut root = Map::with_capacity(3);
    root.insert("type".into(), Value::String("object".into()));
    root.insert("properties".into(), Value::Object(props));
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    Value::Object(root)
}

/// Shared JSON operation argument extractor across HTTP UI, ACP, and runtime channels.
pub use ha_types::{JsonFieldMap, JsonOpArgs};

fn validate_single_param_value(op_name: &str, spec: &ParamSpec, val: &Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    let ok = match spec.ty {
        ParamType::Str | ParamType::StrEnum(_) => val.is_string(),
        ParamType::Int => val.is_i64() || val.is_u64(),
        ParamType::Num => val.is_number(),
        ParamType::Bool => val.is_boolean(),
        ParamType::StrArray => val.as_array().is_some_and(|arr| {
            arr.iter()
                .all(|it| it.is_string() || it.get("label").and_then(Value::as_str).is_some())
        }),
        ParamType::IntArray => val
            .as_array()
            .is_some_and(|arr| arr.iter().all(|it| it.is_i64() || it.is_u64())),
        ParamType::BoolMap => val
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_boolean)),
        ParamType::StrMap => val
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_string)),
        ParamType::Obj(sub) => {
            if !val.is_object() {
                false
            } else {
                validate_op_params_value(op_name, sub, val)?;
                true
            }
        }
        ParamType::ObjArray(sub) => {
            let Some(arr) = val.as_array() else {
                return Err(format!(
                    "invalid `{}` for `{op_name}`: expected array of objects",
                    spec.name
                ));
            };
            for item in arr {
                if !item.is_object() {
                    return Err(format!(
                        "invalid `{}` item for `{op_name}`: expected object",
                        spec.name
                    ));
                }
                validate_op_params_value(op_name, sub, item)?;
            }
            true
        }
    };
    if !ok {
        return Err(format!(
            "invalid parameter type for `{}` in `{op_name}`",
            spec.name
        ));
    }
    Ok(())
}

fn has_alias_satisfied<'a>(
    params: &[ParamSpec],
    primary: &str,
    mut lookup: impl FnMut(&str) -> Option<&'a Value>,
) -> bool {
    params.iter().any(|cand| {
        cand.name != primary
            && cand.desc.contains("Alias for ")
            && cand.desc.contains(primary)
            && lookup(cand.name).is_some_and(|v| !v.is_null())
    })
}

/// Shared cross-channel parameter validator driven directly by `ParamSpec`.
pub fn validate_op_params_value(
    op_name: &str,
    params: &[ParamSpec],
    args: &Value,
) -> Result<(), String> {
    if params.is_empty() {
        return Ok(());
    }
    let Some(map) = args.as_object() else {
        if args.is_null() && params.iter().all(|p| !p.required) {
            return Ok(());
        }
        return Err(format!("invalid arguments for `{op_name}`: expected JSON object"));
    };
    for spec in params {
        match map.get(spec.name) {
            Some(v) if !v.is_null() => validate_single_param_value(op_name, spec, v)?,
            _ if spec.required => {
                if !has_alias_satisfied(params, spec.name, |k| map.get(k)) {
                    return Err(format!("missing required `{}` field", spec.name));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn validate_op_param_types_map(
    op_name: &str,
    params: &[ParamSpec],
    args: &BTreeMap<String, Value>,
) -> Result<(), String> {
    for spec in params {
        if let Some(v) = args.get(spec.name) {
            if !v.is_null() {
                validate_single_param_value(op_name, spec, v)?;
            }
        }
    }
    Ok(())
}

pub fn validate_kernel_tool_args(
    tool_name: &str,
    args: &BTreeMap<String, Value>,
) -> Result<(), String> {
    let Some(row) = lookup_op_contract(tool_name) else {
        return Ok(());
    };
    validate_op_param_types_map(tool_name, row.params, args)
}

pub fn validate_http_ui_op_args(route: &str, body: &Value) -> Result<(), String> {
    let Some(row) = lookup_http_ui_op_contract(route) else {
        return Err(format!("unregistered HTTP UI operation contract: {route}"));
    };
    validate_op_params_value(route, row.params, body)
}

pub fn validate_acp_op_args(method: &str, params: &Value) -> Result<(), String> {
    let Some(row) = lookup_acp_op_contract(method) else {
        return Err(format!("unregistered ACP operation contract: {method}"));
    };
    validate_op_params_value(method, row.params, params)
}

/// Deterministic single-source renderer for `.tables/permissions.md` generated strictly from
/// `ha-config` operation & architectural permission law tables (zero inline route hardcoding).
pub fn render_permissions_markdown() -> String {
    let mut out = String::from(
        "---\n\
         module: permissions\n\
         mode: generated\n\
         source_paths:\n\
         \x20 - crates/ha-config/src/op_contract_table.rs\n\
         \x20 - crates/ha-server/src/routes/resource_op.rs\n\
         \x20 - crates/ha-server/src/acp.rs\n\
         \x20 - crates/ha-operators/src/fsm/turn_tool_policy_op.rs\n\
         \x20 - crates/ha-operators/src/fsm/task_fsm_op.rs\n\
         ---\n\
         # Role x Channel Permission Matrix\n\n\
         ## Permissions\n\n\
         | Actor | Channel | Target | Effect | Guard | Source |\n\
         | --- | --- | --- | --- | --- | --- |\n",
    );
    for row in OPERATION_CONTRACT_TABLE {
        for actor in std::iter::once(row.permission.actor)
            .chain(row.permission.additional_actors.iter().copied())
        {
            out.push_str(&format!(
                "| {} | agent | {} | allow | {} | {} |\n",
                actor, row.name, row.permission.guard, row.permission.source
            ));
            for alias in row.aliases {
                out.push_str(&format!(
                    "| {} | agent | {} | allow | {} | {} |\n",
                    actor, alias, row.permission.guard, row.permission.source
                ));
            }
        }
    }
    for law in ARCHITECTURAL_PERMISSION_LAW_TABLE {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            law.actor, law.channel, law.target, law.effect, law.guard, law.source
        ));
    }
    for acp in ACP_OP_CONTRACT_TABLE {
        out.push_str(&format!(
            "| external_acp | acp | {} | allow | {} | {} |\n",
            acp.method, acp.guard, acp.source
        ));
    }
    for http in HTTP_UI_OP_CONTRACT_TABLE {
        out.push_str(&format!(
            "| human | http_ui | {} | allow | {} | {} |\n",
            http.route, http.guard, http.source
        ));
    }
    out
}

pub fn export_global_operation_catalog_json() -> Value {
    json!({
        "agent": OPERATION_CONTRACT_TABLE.iter().map(|r| json!({
            "name": r.name,
            "aliases": r.aliases,
            "exposeToModel": r.expose_to_model,
            "actor": r.permission.actor,
            "additionalActors": r.permission.additional_actors,
            "guard": r.permission.guard,
            "schema": compile_param_schema(r.params),
        })).collect::<Vec<_>>(),
        "httpUi": HTTP_UI_OP_CONTRACT_TABLE.iter().map(|r| json!({
            "route": r.route,
            "guard": r.guard,
            "schema": compile_param_schema(r.params),
        })).collect::<Vec<_>>(),
        "acp": ACP_OP_CONTRACT_TABLE.iter().map(|r| json!({
            "method": r.method,
            "readOnly": r.read_only,
            "guard": r.guard,
            "schema": compile_param_schema(r.params),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn permissions_markdown_and_shared_param_validator_have_zero_drift() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let perm_path = repo_root.join(".tables/permissions.md");
        let expected = render_permissions_markdown();
        if std::env::var("HA_SYNC_TABLES").as_deref() == Ok("1") {
            std::fs::write(&perm_path, &expected).expect("write .tables/permissions.md");
        }
        let on_disk = std::fs::read_to_string(&perm_path).expect("read .tables/permissions.md");
        assert_eq!(
            on_disk, expected,
            "`.tables/permissions.md` drifted from `ha_config::op_contract_table` (run with HA_SYNC_TABLES=1 to sync)"
        );

        // Shared ParamSpec validator positive, alias, and negative proofs
        assert!(validate_acp_op_args("session/permission_response", &json!({})).is_err());
        assert!(validate_acp_op_args(
            "session/permission_response",
            &json!({ "taskId": "task-1", "decision": "approve" })
        )
        .is_ok());

        let alias_map: BTreeMap<String, Value> =
            serde_json::from_value(json!({ "ticketId": "tkt-1", "resolution": "fixed" })).unwrap();
        assert!(
            validate_kernel_tool_args("ticket.resolve", &alias_map).is_ok(),
            "alias parameter `resolution` must pass kernel tool type check"
        );
        // Legacy tool name alias lookup (`task.create` -> `swarm.spawn`) validates cleanly
        let legacy_spawn_map: BTreeMap<String, Value> =
            serde_json::from_value(json!({ "title": "sub", "directive": "run", "subagentRole": "worker" })).unwrap();
        assert!(validate_kernel_tool_args("task.create", &legacy_spawn_map).is_ok());
        assert!(validate_kernel_tool_args("swarm.spawn", &legacy_spawn_map).is_ok());

        let bad_type_map: BTreeMap<String, Value> =
            serde_json::from_value(json!({ "ticketId": 123, "summary": "fixed" })).unwrap();
        assert!(validate_kernel_tool_args("ticket.resolve", &bad_type_map).is_err());
    }

    fn assert_strict_json_schema_node(ctx: &str, node: &Value) {
        let obj = node
            .as_object()
            .unwrap_or_else(|| panic!("{ctx}: schema node must be object, got {node}"));
        let ty = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{ctx}: schema node missing `type`: {node}"));
        match ty {
            "array" => {
                let items = obj
                    .get("items")
                    .filter(|v| v.is_object())
                    .unwrap_or_else(|| panic!("{ctx}: array schema missing object `items`: {node}"));
                assert_strict_json_schema_node(&format!("{ctx}.items"), items);
            }
            "object" => {
                let props = obj.get("properties").and_then(Value::as_object);
                let addl = obj.get("additionalProperties").filter(|v| v.is_object());
                assert!(
                    props.is_some() || addl.is_some(),
                    "{ctx}: object schema missing `properties` or `additionalProperties`: {node}"
                );
                if let Some(props_map) = props {
                    for (k, v) in props_map {
                        assert_strict_json_schema_node(&format!("{ctx}.properties.{k}"), v);
                    }
                }
                if let Some(addl_schema) = addl {
                    assert_strict_json_schema_node(
                        &format!("{ctx}.additionalProperties"),
                        addl_schema,
                    );
                }
            }
            _ => {}
        }
    }

    #[test]
    fn all_compiled_operation_schemas_are_strict_json_schema() {
        for row in OPERATION_CONTRACT_TABLE {
            assert_strict_json_schema_node(
                &format!("kernel:{}", row.name),
                &compile_param_schema(row.params),
            );
        }
        for row in HTTP_UI_OP_CONTRACT_TABLE {
            assert_strict_json_schema_node(
                &format!("http_ui:{}", row.route),
                &compile_param_schema(row.params),
            );
        }
        for row in ACP_OP_CONTRACT_TABLE {
            assert_strict_json_schema_node(
                &format!("acp:{}", row.method),
                &compile_param_schema(row.params),
            );
        }
        let catalog = export_global_operation_catalog_json();
        for section in ["agent", "httpUi", "acp"] {
            for entry in catalog[section].as_array().expect("catalog array") {
                assert_strict_json_schema_node(&format!("catalog:{section}"), &entry["schema"]);
            }
        }

        // Typed ObjArray positive & negative proofs for the 3 former AnyArray contracts
        let valid_policy: BTreeMap<String, Value> = serde_json::from_value(json!({
            "action": "update_policy",
            "scope": "global",
            "approvalRouteOverrides": [{
                "role": "implicit",
                "trigger": "destructive_capability",
                "route": "escalate_to_human",
                "requiresHuman": true,
                "rationale": "safety guard"
            }]
        }))
        .unwrap();
        assert!(validate_kernel_tool_args("policy.manage", &valid_policy).is_ok());

        let missing_req_policy: BTreeMap<String, Value> = serde_json::from_value(json!({
            "action": "update_policy",
            "approvalRouteOverrides": [{
                "role": "implicit",
                "trigger": "destructive_capability",
                "route": "escalate_to_human"
            }]
        }))
        .unwrap();
        assert!(validate_kernel_tool_args("policy.manage", &missing_req_policy).is_err());

        let non_obj_policy: BTreeMap<String, Value> = serde_json::from_value(json!({
            "action": "update_policy",
            "approvalRouteOverrides": ["not-an-object"]
        }))
        .unwrap();
        assert!(validate_kernel_tool_args("policy.manage", &non_obj_policy).is_err());

        assert!(validate_http_ui_op_args(
            "design.update_participants",
            &json!({
                "participants": [{
                    "id": "p1",
                    "name": "Reviewer",
                    "providerId": "openai",
                    "model": "gpt-5",
                    "effort": null
                }]
            })
        )
        .is_ok());
        assert!(validate_http_ui_op_args(
            "design.update_participants",
            &json!({ "participants": [{ "id": "p1" }] })
        )
        .is_err());
    }
}
