use crate::op_contract_table::{ParamSpec, ParamType};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::{json, Map, Value};

include!(concat!(env!("OUT_DIR"), "/compiled_op_lists.rs"));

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
        SubagentRole::Planner => TOOLS_SUB_PLANNER,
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
            ParamType::AnyArray => json!({ "type": "array" }),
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
