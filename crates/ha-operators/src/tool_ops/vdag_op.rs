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
    // 2. code.op — nn-code actions and trace replay
    mux("code.op", "query", "code.query"),
    mux("code.op", "search", "code.search"),
    mux("code.op", "symbols", "code.symbols"),
    mux("code.op", "calls", "code.calls"),
    mux("code.op", "value_flow", "code.value_flow"),
    mux("code.op", "files", "code.files"),
    mux("code.op", "slice", "code.slice"),
    mux("code.op", "git", "code.git"),
    mux("code.op", "struct", "code.struct"),
    mux("code.op", "batch", "code.batch"),
    mux("code.op", "diff_impact", "code.diff-impact"),
    mux("code.op", "locate_read", "code.locate-read"),
    mux("code.op", "trace", "code.trace"),
    // 3. exec.op — Unified local & remote shell + managed async job lifecycle
    mux("exec.op", "run", "exec_command"),
    mux("exec.op", "remote_run", "remote.exec"),
    mux("exec.op", "status", "exec.status"),
    mux("exec.op", "cancel", "exec.cancel"),
    mux("exec.op", "set_timeout", "exec.set_timeout"),
    mux("exec.op", "machines", "remote.machines"),
    // 4. swarm.op — Unified Swarm orchestration, role comms, DAG mutation & board
    mux("swarm.op", "spawn", "swarm.spawn"),
    mux("swarm.op", "send", "swarm.send"),
    mux("swarm.op", "comm", "comm.send"),
    mux("swarm.op", "list", "swarm.list"),
    mux("swarm.op", "read", "swarm.read"),
    mux("swarm.op", "post", "swarm.post"),
    mux("swarm.op", "board", "swarm.board"),
    mux("swarm.op", "model", "swarm.model"),
    mux("swarm.op", "rewire", "swarm.rewire"),
    mux("swarm.op", "stop", "swarm.stop"),
    // 5. task.op — Task title, checklist plan, manager accept/reject, review report & close
    mux("task.op", "set_title", "task.set_title"),
    mux("task.op", "update_goal", "task.update_goal"),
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
    mux("checkpoint.op", "rollback", "checkpoint.load"),
    mux("checkpoint.op", "load", "checkpoint.load"),
    mux("checkpoint.op", "read", "checkpoint.read"),
    mux("checkpoint.op", "trace", "checkpoint.read"),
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
    // 11. gov.op — Charter, permission policy, reversible cluster stabilization, workspace & QQ
    mux("gov.op", "charter_read", "charter.read"),
    mux("gov.op", "charter_update", "charter.update"),
    mux("gov.op", "policy_manage", "policy.manage"),
    mux("gov.op", "cluster_stabilize", "cluster.stabilize"),
    mux("gov.op", "workspace_create", "workspace.create"),
    mux("gov.op", "qqbot_send", "qqbot.send"),
    // 12. media.op — Browser bridge, image generation, ZTerm file delivery/hub/sync, OTA & vault
    mux("media.op", "browser_nodes", "browser.nodes"),
    mux("media.op", "browser_op", "browser.op"),
    mux("media.op", "browser_takeover", "browser.takeover"),
    mux("media.op", "image_generate", "image.generate"),
    mux("media.op", "file_deliver", "file.deliver"),
    mux("media.op", "file_hub", "file.hub"),
    mux("media.op", "file_sync", "file.sync"),
    mux("media.op", "node_upgrade", "node.upgrade"),
    mux("media.op", "vault_request_credential", "vault.request_credential"),
    // 13. mobile.op — Android VirtualDisplay & local device bridge
    mux("mobile.op", "vscreen_create", "vscreen.create"),
    mux("mobile.op", "vscreen_destroy", "vscreen.destroy"),
    mux("mobile.op", "vscreen_launch_app", "vscreen.launch_app"),
    mux("mobile.op", "vscreen_observe", "vscreen.observe"),
    mux("mobile.op", "vscreen_act", "vscreen.act"),
    mux("mobile.op", "vscreen_status", "vscreen.status"),
    mux("mobile.op", "android_list_apps", "android.list_apps"),
    mux("mobile.op", "android_a11y", "android.a11y"),
    mux("mobile.op", "android_browser_search", "android.browser_search"),
    mux("mobile.op", "android_export_visible", "android.export_visible"),
    // 14. desktop.op — Native macOS Computer Use ops (CUA_EXECUTORS only)
    mux("desktop.op", "cua_op", "cua.op"),
    mux("desktop.op", "cua_batch", "cua.batch"),
    mux("desktop.op", "cua_reset", "cua.reset"),
    // 15. mcp.op — Lazy MCP tools, resources & SEP-3415 event subscriptions
    mux("mcp.op", "call", "mcp.call"),
    mux("mcp.op", "list_servers", "mcp.list_servers"),
    mux("mcp.op", "list_tools", "mcp.list_tools"),
    mux("mcp.op", "list_resources", "mcp.list_resources"),
    mux("mcp.op", "read_resource", "mcp.read_resource"),
    mux("mcp.op", "list_events", "mcp.list_events"),
    mux("mcp.op", "events_list_subscriptions", "mcp.events_list_subscriptions"),
    mux("mcp.op", "events_manage", "mcp.events_manage"),
    // 16. evo.op — Self-evolution, dynamic plugin RSI & human-gated upgrade inbox
    mux("evo.op", "evolution_inspect", "tech_master.evolution_inspect"),
    mux("evo.op", "evolution_stage", "tech_master.evolution_stage"),
    mux("evo.op", "evolution_transition", "tech_master.evolution_transition"),
    mux("evo.op", "evolution_retrospective", "tech_master.evolution_retrospective"),
    mux("evo.op", "override_manage", "tech_master.override_manage"),
    mux("evo.op", "override_telemetry", "tech_master.override_telemetry"),
    mux("evo.op", "plugin_inspect", "plugin.inspect"),
    mux("evo.op", "plugin_stage", "plugin.stage"),
    mux("evo.op", "plugin_rehearse", "plugin.rehearse"),
    mux("evo.op", "plugin_promote", "plugin.promote"),
    mux("evo.op", "plugin_rollback", "plugin.rollback"),
    mux("evo.op", "upgrade_request", "upgrade.request"),
    mux("evo.op", "upgrade_inbox_list", "upgrade.inbox_list"),
    mux("evo.op", "upgrade_triage", "upgrade.triage"),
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
    "gov.op",
    "media.op",
    "mobile.op",
    "desktop.op",
    "mcp.op",
    "evo.op",
];

pub fn is_high_density_mux_operator(name: &str) -> bool {
    HIGH_DENSITY_MUX_OPERATORS.contains(&name)
}

/// Resolves a double-underscore mux alias (`fs__op`, `exec__op`, `swarm__op`, ...) to its
/// canonical mux operator (`fs.op`, `exec.op`, `swarm.op`) strictly from the single-source
/// `HIGH_DENSITY_MUX_OPERATORS` registry. Returns `None` when no registered mux operator
/// derives `name`, so unknown names are never invented into a real tool.
pub fn lookup_high_density_mux_alias(name: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(HIGH_DENSITY_MUX_OPERATORS, |op| {
        op.replace('.', "__") == name
    })
    .expect("HIGH_DENSITY_MUX_OPERATORS must be unique")
    .copied()
}

/// Canonical mux operator name for `name`; names that are not a registered alias pass through
/// unchanged (canonical names already match `HIGH_DENSITY_MUX_OPERATORS`, and unknown names
/// keep their original spelling for downstream error text).
pub fn normalize_high_density_mux_alias(name: &str) -> &str {
    lookup_high_density_mux_alias(name).unwrap_or(name)
}

pub fn lookup_high_density_target(mux_op: &str, action: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(HIGH_DENSITY_OP_LOWERING_TABLE, |r| {
        r.mux_op == mux_op && r.action == action
    })
    .expect("HIGH_DENSITY_OP_LOWERING_TABLE rules must be unique")
    .map(|r| r.target_op)
}

/// Returns true when `dev` looks like a local filesystem path rather than a ZTerm remote device ID.
pub fn is_local_path_like_device(dev: &str) -> bool {
    let trimmed = dev.trim();
    trimmed.contains(['/', '\\'])
}

fn looks_like_shell_command_in_action(action: &str) -> bool {
    action
        .chars()
        .any(|c| matches!(c, ' ' | '\t' | '\n' | ';' | '|' | '&' | '/'))
}

fn shell_single_quote(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn has_non_empty_command(args: &BTreeMap<String, Value>) -> bool {
    if args
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    args.get("params")
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("command"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn valid_actions_for_mux(mux_op: &str) -> Vec<&'static str> {
    HIGH_DENSITY_OP_LOWERING_TABLE
        .iter()
        .filter(|r| r.mux_op == mux_op)
        .map(|r| r.action)
        .collect()
}

/// Lowers any high-density action-muxed call (`fs.op`, `swarm.op`, `task.op`, etc.) into its
/// canonical underlying `ToolCall` before role budget, permission, and sandbox gates run.
/// Accepts arguments either flat at top level or nested inside `params: { ... }` (merging both,
/// and mapping `subAction` -> `action` for underlying ops that take their own `action` field).
pub fn lower_high_density_tool_call(call: &ToolCall) -> Result<ToolCall, ToolResult> {
    let mux_op = normalize_high_density_mux_alias(&call.name);
    if !is_high_density_mux_operator(mux_op) {
        return Ok(call.clone());
    }
    let action = match call
        .arguments
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(a) => a,
        None if mux_op == "exec.op" && has_non_empty_command(&call.arguments) => "run",
        None => {
            return Err(denied_result(
                call,
                &format!("`{}` requires a non-empty string `action`", call.name),
            ));
        }
    };

    let (mut target_op, command_from_action) = match lookup_high_density_target(mux_op, action) {
        Some(target) => (target, false),
        None if mux_op == "exec.op"
            && !has_non_empty_command(&call.arguments)
            && looks_like_shell_command_in_action(action) =>
        {
            ("exec_command", true)
        }
        None => {
            let valid = valid_actions_for_mux(mux_op).join(", ");
            return Err(denied_result(
                call,
                &format!(
                    "unknown action `{action}` for `{}` (valid actions: {valid})",
                    call.name
                ),
            ));
        }
    };

    let mut merged: BTreeMap<String, Value> = BTreeMap::new();
    for (k, v) in &call.arguments {
        if k == "action" || k == "params" {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    if command_from_action {
        merged.insert("command".to_string(), Value::String(action.to_string()));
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
    if mux_op == "checkpoint.op" && action == "trace" {
        merged
            .entry("includeTrace".to_string())
            .or_insert(Value::Bool(true));
    }
    if target_op == "swarm.send" && !merged.contains_key("targetTaskId") {
        if let Some(tid) = merged.remove("taskId") {
            merged.insert("targetTaskId".to_string(), tid);
        }
    }

    // `exec.op(action="run", device="<peer>")` routes to `remote.exec` only for remote node IDs;
    // when `device` looks like a local directory path, keep it local and prefix `cd '<dir>' &&`.
    if target_op == "exec_command" {
        let device_opt = merged
            .get("device")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|d| !d.is_empty() && !d.eq_ignore_ascii_case("local"))
            .map(str::to_string);
        if let Some(dev) = device_opt {
            if is_local_path_like_device(&dev) {
                merged.remove("device");
                if let Some(cmd) = merged
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty() && !c.starts_with("cd "))
                    .map(str::to_string)
                {
                    merged.insert(
                        "command".to_string(),
                        Value::String(format!("cd {} && {cmd}", shell_single_quote(&dev))),
                    );
                }
            } else {
                target_op = "remote.exec";
            }
        }
    }

    Ok(ToolCall {
        call_id: call.call_id.clone(),
        name: target_op.to_string(),
        arguments: merged,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutatingPathExtractKind {
    SinglePath,
    MultiEdit,
    RegexReplace,
}

// @table:decisions object=MutatingFilePathExtractor module=vdag_op
const MUTATING_FILE_PATH_EXTRACTOR_TABLE: &[(&'static str, MutatingPathExtractKind)] = &[
    ("write_file", MutatingPathExtractKind::SinglePath),
    ("file.write", MutatingPathExtractKind::SinglePath),
    ("edit_file", MutatingPathExtractKind::SinglePath),
    ("file.edit", MutatingPathExtractKind::SinglePath),
    ("apply_patch", MutatingPathExtractKind::SinglePath),
    ("fs.multi_edit", MutatingPathExtractKind::MultiEdit),
    ("fs.regex_replace", MutatingPathExtractKind::RegexReplace),
];

/// Collects every workspace file path targeted by a mutating file tool (including multi-file
/// `fs.multi_edit` and `fs.regex_replace`) so `DesignWriteScope`, `BusyRouterDenyWrite`,
/// `HighRiskSurface`, and `max_changed_files` check all touched files without blind spots.
pub fn collect_mutating_file_paths(call: &ToolCall) -> Vec<&str> {
    let kind = appsdk_table_engine::find_rule(MUTATING_FILE_PATH_EXTRACTOR_TABLE, |row| {
        row.0 == call.name.as_str()
    })
    .expect("MUTATING_FILE_PATH_EXTRACTOR_TABLE must be conflict-free")
    .map(|row| row.1);
    match kind {
        Some(MutatingPathExtractKind::SinglePath) => call
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
        Some(MutatingPathExtractKind::MultiEdit) => {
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
        Some(MutatingPathExtractKind::RegexReplace) => {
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
        None => Vec::new(),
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

    #[test]
    fn code_op_lowers_all_actions_and_keeps_native_parameters() {
        use serde_json::json;

        let cases = [
            ("query", "code.query", json!({"query": "find callers", "limit": 7})),
            ("search", "code.search", json!({"pattern": "a|b", "regex": true, "multiline": false})),
            ("symbols", "code.symbols", json!({"file": "src/lib.rs", "list": true})),
            ("calls", "code.calls", json!({"symbol": "run", "direction": "both"})),
            ("value_flow", "code.value_flow", json!({"symbol": "x", "autoAnchor": true})),
            ("files", "code.files", json!({"scope": "src", "glob": "*.rs", "depth": 2})),
            ("slice", "code.slice", json!({"ranges": ["src/lib.rs:1-4", "src/lib.rs:7-9"]})),
            ("git", "code.git", json!({"subcmd": "log", "maxEntries": 2})),
            ("struct", "code.struct", json!({"file": "Cargo.toml", "path": "package.name"})),
            ("batch", "code.batch", json!({"requests": [
                {"id": "b", "cmd": "search", "args": {"pattern": "a|b", "regex": true, "max-results": 2}},
                {"id": "a", "cmd": "slice", "args": {"range": ["src/lib.rs:1-4"], "max-total-lines": 4}}
            ]})),
            ("diff_impact", "code.diff-impact", json!({"rev": "HEAD", "maxDepth": 3})),
            ("locate_read", "code.locate-read", json!({"pattern": "a.b", "regex": false})),
            ("trace", "code.trace", json!({"last": true})),
            ("trace", "code.trace", json!({"runId": "nn-code-123"})),
        ];
        for (action, target, params) in cases {
            let mut arguments = BTreeMap::from([("action".into(), json!(action))]);
            if action == "search" {
                arguments.insert("withTrace".into(), json!(true));
                arguments.insert("compact".into(), json!(true));
            }
            let mut expected = arguments.clone();
            expected.remove("action");
            expected.extend(params.as_object().unwrap().clone());
            arguments.insert("params".into(), params);
            let call = ToolCall {
                call_id: "p4a".into(),
                name: "code.op".into(),
                arguments,
            };
            let lowered = lower_high_density_tool_call(&call).unwrap();
            assert_eq!(lowered.call_id, call.call_id);
            assert_eq!(lowered.name, target, "{action}");
            assert_eq!(lowered.arguments, expected, "{action}");
        }
    }

    #[test]
    fn exec_op_defaults_missing_action_to_run_when_command_present() {
        let call = ToolCall {
            call_id: "c1".into(),
            name: "exec.op".into(),
            arguments: BTreeMap::from([("command".into(), serde_json::json!("echo hi"))]),
        };
        let lowered = lower_high_density_tool_call(&call).expect("should normalize to run");
        assert_eq!(lowered.name, "exec_command");
        assert_eq!(lowered.arguments.get("command").and_then(Value::as_str), Some("echo hi"));

        let empty = ToolCall {
            call_id: "c2".into(),
            name: "exec.op".into(),
            arguments: BTreeMap::new(),
        };
        assert!(lower_high_density_tool_call(&empty).is_err());
    }
}

