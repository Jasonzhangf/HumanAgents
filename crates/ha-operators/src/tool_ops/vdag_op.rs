//! Pure High-Density Action-Muxed Operator Lowering & Single-Turn Topological Micro-DAG (`vdag.exec`) Planner.
//!
//! Converges the model-exposed tool surface down to 12 high-density operators + `vdag.exec`
//! while preserving 100% of canonical kernel/workspace tool contracts, role boundaries,
//! sandbox/Seatbelt checks, busy-write gates, and legacy alias compatibility.

use crate::tool_ops::denied_result;
use ha_types::{ToolCall, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_VDAG_NODES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighDensityOpLoweringRow {
    pub mux_op: &'static str,
    pub action: &'static str,
    pub target_op: &'static str,
}

const fn mux(
    mux_op: &'static str,
    action: &'static str,
    target_op: &'static str,
) -> HighDensityOpLoweringRow {
    HighDensityOpLoweringRow {
        mux_op,
        action,
        target_op,
    }
}

// @table:decisions object=HighDensityOpLowering module=vdag_op
pub const HIGH_DENSITY_OP_LOWERING_TABLE: &[HighDensityOpLoweringRow] = &[
    // 1. fs.op — Workspace files, multimodal image read & in-process native batch ops
    mux("fs.op", "read", "read_file"),
    mux("fs.op", "read_batch", "fs.read_batch"),
    mux("fs.op", "read_image", "read_image"),
    mux("fs.op", "write", "write_file"),
    mux("fs.op", "edit", "edit_file"),
    mux("fs.op", "multi_edit", "fs.multi_edit"),
    mux("fs.op", "regex_replace", "fs.regex_replace"),
    // 2. code.op — In-process AST & symbol/call/value-flow intelligence
    mux("code.op", "query", "code.query"),
    mux("code.op", "search", "code.search"),
    mux("code.op", "symbols", "code.symbols"),
    mux("code.op", "calls", "code.calls"),
    mux("code.op", "value_flow", "code.value_flow"),
    // 3. exec.op — Unified local & remote shell + managed async job lifecycle
    mux("exec.op", "run", "exec_command"),
    mux("exec.op", "remote_run", "remote.exec"),
    mux("exec.op", "status", "exec.status"),
    mux("exec.op", "cancel", "exec.cancel"),
    mux("exec.op", "set_timeout", "exec.set_timeout"),
    mux("exec.op", "machines", "remote.machines"),
    // 4. swarm.op — Unified Swarm orchestration, DAG mutation & board
    mux("swarm.op", "spawn", "swarm.spawn"),
    mux("swarm.op", "send", "swarm.send"),
    mux("swarm.op", "list", "swarm.list"),
    mux("swarm.op", "read", "swarm.read"),
    mux("swarm.op", "post", "swarm.post"),
    mux("swarm.op", "board", "swarm.board"),
    mux("swarm.op", "model", "swarm.model"),
    mux("swarm.op", "rewire", "swarm.rewire"),
    mux("swarm.op", "stop", "swarm.stop"),
    // 5. task.op — Task title, checklist plan, manager accept/reject, review report & close
    mux("task.op", "set_title", "task.set_title"),
    mux("task.op", "plan", "plan.update"),
    mux("task.op", "accept", "task.accept"),
    mux("task.op", "reject", "task.reject"),
    mux("task.op", "write_review", "review.write_report"),
    mux("task.op", "close", "task.close"),
    // 6. user.op — Human channel updates, artifact presentation, structured ask & habits
    mux("user.op", "reply", "user.reply"),
    mux("user.op", "present", "user.present"),
    mux("user.op", "ask", "ask.user"),
    mux("user.op", "habits_read", "user.habits_read"),
    mux("user.op", "habits_save", "user.habits_save"),
    // 7. escalate.op — Upstream agent escalation, approval triad & priority/comm inboxes
    mux("escalate.op", "ask_agent", "ask.agent"),
    mux("escalate.op", "request_permission", "permission.request"),
    mux("escalate.op", "approve", "approval.approve"),
    mux("escalate.op", "reject", "approval.reject"),
    mux("escalate.op", "escalate", "approval.escalate"),
    mux("escalate.op", "inbox", "inbox.list"),
    mux("escalate.op", "comm_inbox", "comm.inbox"),
    // 8. checkpoint.op — Reasoning spine & checkpoint tree lifecycle
    mux("checkpoint.op", "save", "checkpoint.save"),
    mux("checkpoint.op", "load", "checkpoint.load"),
    mux("checkpoint.op", "read", "checkpoint.read"),
    mux("checkpoint.op", "tree", "checkpoint.tree"),
    mux("checkpoint.op", "search", "checkpoint.search"),
    mux("checkpoint.op", "edit", "checkpoint.edit"),
    mux("checkpoint.op", "prune", "checkpoint.prune"),
    // 9. ledger.op — Bug, cross-project Ticket & Memory curation ledgers
    mux("ledger.op", "bug_search", "bug.search"),
    mux("ledger.op", "bug_create", "bug.create"),
    mux("ledger.op", "bug_reopen", "bug.reopen"),
    mux("ledger.op", "bug_update", "bug.update"),
    mux("ledger.op", "ticket_create", "ticket.create"),
    mux("ledger.op", "ticket_update", "ticket.update"),
    mux("ledger.op", "ticket_resolve", "ticket.resolve"),
    mux("ledger.op", "ticket_reject", "ticket.reject"),
    mux("ledger.op", "memory_commit", "memory.commit_default"),
    mux("ledger.op", "memory_propose", "memory.propose_approval"),
    // 10. schedule.op — Project timers & global persistent Patrol jobs
    mux("schedule.op", "timer", "timer.schedule"),
    mux("schedule.op", "patrol_status", "patrol.status"),
    mux("schedule.op", "patrol_subscribe", "patrol.subscribe"),
    mux("schedule.op", "patrol_unsubscribe", "patrol.unsubscribe"),
    mux("schedule.op", "patrol_create", "patrol.create"),
    mux("schedule.op", "patrol_list", "patrol.list"),
    mux("schedule.op", "patrol_update", "patrol.update"),
    mux("schedule.op", "patrol_silence", "patrol.silence"),
    mux("schedule.op", "patrol_delete", "patrol.delete"),
    mux("schedule.op", "patrol_trigger", "patrol.trigger"),
    // 11. edge.op — Browser, image gen, file delivery/hub/sync, CUA, lazy MCP, admin & evolution
    mux("edge.op", "tool_help", "tool.help"),
    mux("edge.op", "browser_nodes", "browser.nodes"),
    mux("edge.op", "browser_op", "browser.op"),
    mux("edge.op", "browser_takeover", "browser.takeover"),
    mux("edge.op", "file_deliver", "file.deliver"),
    mux("edge.op", "file_hub", "file.hub"),
    mux("edge.op", "file_sync", "file.sync"),
    mux("edge.op", "image_generate", "image.generate"),
    mux("edge.op", "cua_op", "cua.op"),
    mux("edge.op", "cua_batch", "cua.batch"),
    mux("edge.op", "cua_reset", "cua.reset"),
    mux("edge.op", "mcp_servers", "mcp.list_servers"),
    mux("edge.op", "mcp_tools", "mcp.list_tools"),
    mux("edge.op", "mcp_call", "mcp.call"),
    mux("edge.op", "mcp_resources", "mcp.list_resources"),
    mux("edge.op", "mcp_read", "mcp.read_resource"),
    mux("edge.op", "qq_send", "qqbot.send"),
    mux("edge.op", "workspace_create", "workspace.create"),
    mux("edge.op", "policy_manage", "policy.manage"),
    mux("edge.op", "node_upgrade", "node.upgrade"),
    mux("edge.op", "vault_request", "vault.request_credential"),
    mux("edge.op", "evo_inspect", "tech_master.evolution_inspect"),
    mux("edge.op", "evo_stage", "tech_master.evolution_stage"),
    mux("edge.op", "evo_transition", "tech_master.evolution_transition"),
    mux("edge.op", "evo_retrospective", "tech_master.evolution_retrospective"),
    mux("edge.op", "override_manage", "tech_master.override_manage"),
    mux("edge.op", "override_telemetry", "tech_master.override_telemetry"),
];

pub const HIGH_DENSITY_MUX_OPERATORS: &[&str] = &[
    "fs.op",
    "code.op",
    "exec.op",
    "swarm.op",
    "task.op",
    "user.op",
    "escalate.op",
    "checkpoint.op",
    "ledger.op",
    "schedule.op",
    "edge.op",
];

pub fn is_high_density_mux_operator(name: &str) -> bool {
    HIGH_DENSITY_MUX_OPERATORS.contains(&name)
}

pub fn lookup_high_density_target(mux_op: &str, action: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(HIGH_DENSITY_OP_LOWERING_TABLE, |r| {
        r.mux_op == mux_op && r.action == action
    })
    .expect("HIGH_DENSITY_OP_LOWERING_TABLE rules must be unique")
    .map(|r| r.target_op)
}

/// Lowers any high-density action-muxed call (`fs.op`, `swarm.op`, `task.op`, etc.) into its
/// canonical underlying `ToolCall` before role budget, permission, and sandbox gates run.
/// Accepts arguments either flat at top level or nested inside `params: { ... }` (merging both,
/// and mapping `subAction` -> `action` for underlying ops that take their own `action` field).
pub fn lower_high_density_tool_call(call: &ToolCall) -> Result<ToolCall, ToolResult> {
    if !is_high_density_mux_operator(&call.name) {
        return Ok(call.clone());
    }
    let action = call
        .arguments
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            denied_result(
                call,
                &format!("`{}` requires a non-empty string `action`", call.name),
            )
        })?;

    let Some(mut target_op) = lookup_high_density_target(&call.name, action) else {
        return Err(denied_result(
            call,
            &format!("unknown action `{action}` for `{}`", call.name),
        ));
    };

    let mut merged: BTreeMap<String, Value> = BTreeMap::new();
    for (k, v) in &call.arguments {
        if k == "action" || k == "params" {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    if let Some(params_val) = call.arguments.get("params") {
        if !params_val.is_null() {
            let Some(obj) = params_val.as_object() else {
                return Err(denied_result(
                    call,
                    &format!("`{}` optional `params` must be a JSON object", call.name),
                ));
            };
            // Preserve `cua.op`'s own `params` field when action == "cua_op" and inner `op` is already flat!
            if target_op == "cua.op" && merged.contains_key("op") {
                merged.insert("params".to_string(), params_val.clone());
            } else {
                for (k, v) in obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if let Some(sub_action) = merged.remove("subAction") {
        merged.entry("action".to_string()).or_insert(sub_action);
    }

    // `exec.op(action="run", device="<peer>")` seamlessly routes to `remote.exec` when a remote device is specified.
    if target_op == "exec_command" {
        if let Some(dev) = merged
            .get("device")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|d| !d.is_empty() && !d.eq_ignore_ascii_case("local"))
        {
            let _ = dev;
            target_op = "remote.exec";
        }
    }

    Ok(ToolCall {
        call_id: call.call_id.clone(),
        name: target_op.to_string(),
        arguments: merged,
    })
}

/// Collects every workspace file path targeted by a mutating file tool (including multi-file
/// `fs.multi_edit` and `fs.regex_replace`) so `DesignWriteScope`, `BusyRouterDenyWrite`,
/// `HighRiskSurface`, and `max_changed_files` check all touched files without blind spots.
pub fn collect_mutating_file_paths(call: &ToolCall) -> Vec<&str> {
    match call.name.as_str() {
        "write_file" | "file.write" | "edit_file" | "file.edit" | "apply_patch" => call
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
        "fs.multi_edit" => {
            let mut out = Vec::new();
            if let Some(p) = call
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push(p);
            }
            if let Some(arr) = call.arguments.get("edits").and_then(Value::as_array) {
                for item in arr {
                    if let Some(p) = item
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !out.contains(&p) {
                            out.push(p);
                        }
                    }
                }
            }
            out
        }
        "fs.regex_replace" => {
            let mut out = Vec::new();
            if let Some(p) = call
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push(p);
            }
            if let Some(arr) = call.arguments.get("paths").and_then(Value::as_array) {
                for item in arr {
                    if let Some(p) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if !out.contains(&p) {
                            out.push(p);
                        }
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VdagNodeSpec {
    pub id: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub continue_on_error: bool,
}

#[derive(Debug, Clone)]
pub struct VdagStepRecord {
    pub id: String,
    pub tool: String,
    pub ok: bool,
    pub skipped: bool,
    pub duration_ms: u64,
    pub output: String,
    pub parsed_json: Option<Value>,
}

impl VdagStepRecord {
    pub fn from_output(
        id: String,
        tool: String,
        ok: bool,
        skipped: bool,
        duration_ms: u64,
        output: String,
    ) -> Self {
        let trimmed = output.trim();
        let parsed_json = ((trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        .then(|| serde_json::from_str::<Value>(trimmed).ok())
        .flatten();
        Self {
            id,
            tool,
            ok,
            skipped,
            duration_ms,
            output,
            parsed_json,
        }
    }
}

/// Validates DAG structure and partitions `nodes` into deterministic topological execution waves.
pub fn plan_vdag_topological_waves(nodes: &[VdagNodeSpec]) -> Result<Vec<Vec<usize>>, String> {
    if nodes.is_empty() {
        return Err("vdag.exec requires a non-empty `nodes` array".to_string());
    }
    if nodes.len() > MAX_VDAG_NODES {
        return Err(format!(
            "vdag.exec supports at most {MAX_VDAG_NODES} nodes per single-turn graph (got {})",
            nodes.len()
        ));
    }

    let mut id_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, n) in nodes.iter().enumerate() {
        let id = n.id.trim();
        if id.is_empty() {
            return Err(format!("vdag.exec node[{idx}] has empty `id`"));
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            return Err(format!(
                "vdag.exec node `{id}` must contain only ASCII alphanumeric, `_`, or `-` characters"
            ));
        }
        let tool = n.tool.trim();
        if tool.is_empty() {
            return Err(format!("vdag.exec node `{id}` has empty `tool`"));
        }
        if tool == "vdag.exec" {
            return Err(format!(
                "vdag.exec node `{id}` cannot recursively invoke `vdag.exec`"
            ));
        }
        if id_to_idx.insert(id, idx).is_some() {
            return Err(format!("vdag.exec duplicate node id `{id}`"));
        }
    }

    let mut in_degree = vec![0usize; nodes.len()];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (idx, n) in nodes.iter().enumerate() {
        let mut seen_deps = BTreeSet::new();
        for raw_dep in &n.depends_on {
            let dep = raw_dep.trim();
            if dep.is_empty() {
                continue;
            }
            let Some(&dep_idx) = id_to_idx.get(dep) else {
                return Err(format!(
                    "vdag.exec node `{}` depends on unknown node `{dep}`",
                    n.id
                ));
            };
            if dep_idx == idx {
                return Err(format!("vdag.exec node `{}` cannot depend on itself", n.id));
            }
            if seen_deps.insert(dep_idx) {
                in_degree[idx] += 1;
                dependents[dep_idx].push(idx);
            }
        }
    }

    let mut waves: Vec<Vec<usize>> = Vec::new();
    let mut ready: Vec<usize> = (0..nodes.len()).filter(|&i| in_degree[i] == 0).collect();
    let mut visited = 0usize;

    while !ready.is_empty() {
        visited += ready.len();
        let mut next_ready = Vec::new();
        for &u in &ready {
            for &v in &dependents[u] {
                in_degree[v] -= 1;
                if in_degree[v] == 0 {
                    next_ready.push(v);
                }
            }
        }
        next_ready.sort_unstable();
        waves.push(ready);
        ready = next_ready;
    }

    if visited != nodes.len() {
        return Err("vdag.exec rejected cyclic node dependencies".to_string());
    }
    Ok(waves)
}

pub fn resolve_vdag_ref_token(
    token: &str,
    completed: &BTreeMap<String, VdagStepRecord>,
) -> Option<Value> {
    let clean = token.trim().strip_prefix('$').unwrap_or(token.trim());
    let (step_id, path) = clean.split_once('.')?;
    let step = completed.get(step_id.trim())?;
    match path.trim() {
        "output" => Some(Value::String(step.output.clone())),
        "ok" => Some(Value::Bool(step.ok)),
        "skipped" => Some(Value::Bool(step.skipped)),
        other => {
            let rel = other.strip_prefix("json.").unwrap_or(other);
            let mut cur = step.parsed_json.as_ref()?;
            for seg in rel.split('.') {
                let s = seg.trim();
                if s.is_empty() {
                    continue;
                }
                if let Some(obj) = cur.as_object() {
                    cur = obj.get(s)?;
                } else if let Some(arr) = cur.as_array() {
                    let idx = s.parse::<usize>().ok()?;
                    cur = arr.get(idx)?;
                } else {
                    return None;
                }
            }
            Some(cur.clone())
        }
    }
}

fn value_to_inline_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn interpolate_template_string(s: &str, completed: &BTreeMap<String, VdagStepRecord>) -> Value {
    let trimmed = s.trim();
    // Exact single `$step.field` token preserves typed JSON value (or string scalar)!
    if trimmed.starts_with('$')
        && !trimmed.contains(char::is_whitespace)
        && !trimmed.contains("{{")
    {
        if let Some(val) = resolve_vdag_ref_token(trimmed, completed) {
            return val;
        }
    }

    if !s.contains("{{") {
        return Value::String(s.to_string());
    }

    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let expr = after_open[..close].trim();
            if let Some(resolved) = resolve_vdag_ref_token(expr, completed) {
                out.push_str(&value_to_inline_string(&resolved));
            } else {
                out.push_str("{{");
                out.push_str(&after_open[..close]);
                out.push_str("}}");
            }
            rest = &after_open[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    Value::String(out)
}

/// Recursively interpolates `$step.field` and `{{step.field}}` bindings across a node's `args`.
pub fn interpolate_vdag_value(
    val: &Value,
    completed: &BTreeMap<String, VdagStepRecord>,
) -> Value {
    match val {
        Value::String(s) => interpolate_template_string(s, completed),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| interpolate_vdag_value(v, completed))
                .collect(),
        ),
        Value::Object(obj) => {
            let mut next = Map::with_capacity(obj.len());
            for (k, v) in obj {
                next.insert(k.clone(), interpolate_vdag_value(v, completed));
            }
            Value::Object(next)
        }
        other => other.clone(),
    }
}

/// Evaluates an optional `when` guard (`"$s1.ok"`, `"!$s1.ok"`, `"$s1.field == val"`, `"$s1.field != val"`).
pub fn evaluate_vdag_when(
    expr: &str,
    completed: &BTreeMap<String, VdagStepRecord>,
) -> Result<bool, String> {
    let raw = expr.trim();
    if raw.is_empty() {
        return Ok(true);
    }
    if let Some((lhs, rhs)) = raw.split_once("==") {
        let lval = resolve_vdag_ref_token(lhs.trim(), completed)
            .map(|v| value_to_inline_string(&v))
            .unwrap_or_default();
        let rval = rhs.trim().trim_matches('"').trim_matches('\'');
        return Ok(lval == rval);
    }
    if let Some((lhs, rhs)) = raw.split_once("!=") {
        let lval = resolve_vdag_ref_token(lhs.trim(), completed)
            .map(|v| value_to_inline_string(&v))
            .unwrap_or_default();
        let rval = rhs.trim().trim_matches('"').trim_matches('\'');
        return Ok(lval != rval);
    }
    let (negated, token) = if let Some(rest) = raw.strip_prefix('!') {
        (true, rest.trim())
    } else {
        (false, raw)
    };
    let Some(val) = resolve_vdag_ref_token(token, completed) else {
        return Err(format!("vdag.exec `when` guard could not resolve `{token}`"));
    };
    let truthy = match val {
        Value::Null => false,
        Value::Bool(b) => b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.trim().is_empty() && s.trim() != "false",
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    };
    Ok(if negated { !truthy } else { truthy })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vdag_planner_partitions_parallel_waves_and_rejects_cycles() {
        let nodes = vec![
            VdagNodeSpec {
                id: "n1".into(),
                tool: "fs.op".into(),
                args: json!({"action": "read", "path": "a.rs"}),
                depends_on: vec![],
                when: None,
                continue_on_error: false,
            },
            VdagNodeSpec {
                id: "n2".into(),
                tool: "code.op".into(),
                args: json!({"action": "query", "symbol": "Foo"}),
                depends_on: vec![],
                when: None,
                continue_on_error: false,
            },
            VdagNodeSpec {
                id: "n3".into(),
                tool: "fs.op".into(),
                args: json!({"action": "edit", "path": "a.rs"}),
                depends_on: vec!["n1".into(), "n2".into()],
                when: None,
                continue_on_error: false,
            },
        ];
        let waves = plan_vdag_topological_waves(&nodes).unwrap();
        assert_eq!(waves, vec![vec![0, 1], vec![2]]);

        let cyclic = vec![
            VdagNodeSpec {
                id: "a".into(),
                tool: "fs.op".into(),
                args: json!({}),
                depends_on: vec!["b".into()],
                when: None,
                continue_on_error: false,
            },
            VdagNodeSpec {
                id: "b".into(),
                tool: "fs.op".into(),
                args: json!({}),
                depends_on: vec!["a".into()],
                when: None,
                continue_on_error: false,
            },
        ];
        assert!(plan_vdag_topological_waves(&cyclic).is_err());
    }

    #[test]
    fn vdag_interpolation_and_when_guards_resolve_json_and_scalars() {
        let mut completed = BTreeMap::new();
        completed.insert(
            "s1".into(),
            VdagStepRecord::from_output(
                "s1".into(),
                "swarm.spawn".into(),
                true,
                false,
                12,
                r#"{"taskId":"task-99","meta":{"count":3}}"#.into(),
            ),
        );
        let args = json!({
            "exactId": "$s1.taskId",
            "exactCount": "$s1.meta.count",
            "msg": "Created {{s1.taskId}} (ok={{$s1.ok}})"
        });
        let out = interpolate_vdag_value(&args, &completed);
        assert_eq!(out["exactId"], json!("task-99"));
        assert_eq!(out["exactCount"], json!(3));
        assert_eq!(out["msg"], json!("Created task-99 (ok=true)"));
        assert!(evaluate_vdag_when("$s1.ok", &completed).unwrap());
        assert!(!evaluate_vdag_when("!$s1.ok", &completed).unwrap());
        assert!(evaluate_vdag_when("$s1.taskId == 'task-99'", &completed).unwrap());
    }
}
