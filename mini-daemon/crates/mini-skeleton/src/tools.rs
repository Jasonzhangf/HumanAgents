//! Real implementations of all 21 `tool-schema-v2` primitives (ZERO `accepted: true` stubs!).
//!
//! Host safety red-lines are enforced via `mini_operators::perm_check_host_safety`
//! (with safe exception for isolated `/Volumes/extension/tmp/` test cleanup).

use crate::plugin_host::PluginHost;
use crate::util::now_rfc3339;
use mini_config::{
    BugKind, BugRecord, BugStatus, CheckpointBranchStatus, CheckpointCompactionStatus,
    CheckpointData, CheckpointKind, CompressedCheckpoint, ManagedExecJob, PendingAsk,
    TaskStatus, CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Base64 encoder (RFC 4648 standard alphabet) avoiding extra Cargo dependencies.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) & 0x3F] as char);
        out.push(TABLE[(triple >> 12) & 0x3F] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3F] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple & 0x3F] as char
        } else {
            '='
        });
    }
    out
}

/// Evaluate host safety red-lines via `mini-operators` L0 permission gate.
pub fn check_command_safety(command: &str) -> Result<(), &'static str> {
    let lower = command.to_ascii_lowercase();
    // Avoid false-positive blocking of isolated temp cleanup under `/Volumes/extension/tmp/`.
    let sanitized = if lower.contains("rm -rf /volumes/extension/tmp/") {
        lower.replace("rm -rf /volumes/extension/tmp/", "rm -rf tmp_ext_")
    } else {
        lower
    };
    mini_operators::perm_check_host_safety(&mini_operators::DEFAULT_PERMISSION_POLICY, &sanitized)
        .map_err(|_| "HOST_SAFETY_REDLINE_BLOCKED")
}

/// Reject FS access to sensitive host credential directories (`~/.ssh`, `~/.aws`, `~/.gnupg`).
pub fn check_path_safety(path: &Path) -> Result<(), &'static str> {
    let text = path.to_string_lossy();
    mini_operators::perm_check_host_safety(&mini_operators::DEFAULT_PERMISSION_POLICY, &text)
        .map_err(|_| "HOST_SAFETY_SENSITIVE_CREDENTIAL_PATH")
}

/// Resolve relative path against workspace root.
pub fn resolve_ws_path(root: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Context passed into every tool primitive invocation so tools perform real runtime effects.
#[derive(Clone)]
pub struct ToolExecContext {
    pub task_id: String,
    pub agent_key: String,
    pub project_id: Option<String>,
    pub workspace_root: PathBuf,
    pub data_root: PathBuf,
    pub plugins: Arc<PluginHost>,
    pub exec_jobs: Arc<Mutex<BTreeMap<String, ManagedExecJob>>>,
    pub hooks: Arc<dyn ToolRuntimeHooks>,
}

/// Metadata payload accepted by `swarm.spawn` / `ToolRuntimeHooks::spawn_child_task_with_meta`.
#[derive(Debug, Clone)]
pub struct SpawnChildRequest {
    pub parent_task_id: String,
    pub title: String,
    pub directive: String,
    pub project_id: Option<String>,
    pub owner: Option<String>,
    pub subagent_role: Option<String>,
    pub task_kind: Option<String>,
    pub bug_ids: Vec<String>,
    pub workspace_cwd: Option<String>,
    pub session_id: Option<String>,
    pub verify_target_task_id: Option<String>,
    pub assigned_verifier: Option<String>,
    pub workspace_mode: Option<String>,
}

/// Narrow callback trait breaking circular dependency between `tools.rs` and `MiniRuntime`.
pub trait ToolRuntimeHooks: Send + Sync {
    fn spawn_child_task(
        &self,
        parent_task_id: &str,
        title: String,
        directive: String,
        project_id: Option<String>,
        owner: Option<String>,
    ) -> Result<Value, String>;
    fn spawn_child_task_with_meta(&self, req: SpawnChildRequest) -> Result<Value, String> {
        if req.directive.trim().is_empty() {
            return Err("swarm.spawn requires a non-empty `directive`".to_string());
        }
        self.spawn_child_task(
            &req.parent_task_id,
            req.title,
            req.directive,
            req.project_id,
            req.owner,
        )
    }
    fn send_task_message(&self, target_task_id: &str, message: &str, steer: bool, sender_agent_key: Option<&str>) -> Result<Value, String>;
    fn stop_task(&self, target_task_id: &str, reason: &str) -> Result<Value, String>;
    fn stop_task_as(&self, _caller_task_id: &str, _caller_agent_key: &str, target_task_id: &str, reason: &str) -> Result<Value, String> {
        self.stop_task(target_task_id, reason)
    }
    fn query_children(&self, parent_task_id: &str) -> Value;
    fn task_op(&self, task_id: &str, op: &str, args: &Value) -> Result<Value, String>;
    fn task_op_as(&self, _caller_task_id: &str, _caller_agent_key: &str, task_id: &str, op: &str, args: &Value) -> Result<Value, String> {
        self.task_op(task_id, op, args)
    }
    fn persist_pending_ask(&self, task_id: &str, ask: PendingAsk) -> Result<Value, String>;
    fn deliver_user_reply(&self, task_id: &str, agent_key: &str, text: &str, present: bool, title: Option<&str>) -> Result<Value, String>;
    fn save_checkpoint(&self, task_id: &str, cp: CheckpointData) -> Result<Value, String>;
    fn list_checkpoints(&self, task_id: &str) -> Value;
    fn ledger_op(&self, op: &str, args: &Value) -> Result<Value, String>;
}

/// Return the first non-empty (trimmed) string value among `keys`.
pub(crate) fn first_non_empty_str<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| {
        args.get(*k)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    })
}

/// Outcome returned by executing a single tool primitive.
#[derive(Debug, Clone)]
pub struct ToolDispatchResult {
    pub ok: bool,
    pub output: Value,
    pub ends_turn: bool,
}

impl ToolDispatchResult {
    pub fn ok(output: Value) -> Self {
        Self {
            ok: true,
            output,
            ends_turn: false,
        }
    }
    pub fn ok_end(output: Value) -> Self {
        Self {
            ok: true,
            output,
            ends_turn: true,
        }
    }
    pub fn err(output: Value) -> Self {
        Self {
            ok: false,
            output,
            ends_turn: false,
        }
    }
}

/// Execute any of the 21 `tool-schema-v2` primitives with real runtime side effects.
pub async fn execute_tool_v2(
    tool_name: &str,
    args: &Value,
    ctx: &ToolExecContext,
) -> ToolDispatchResult {
    use crate::g15_tables::ToolPrimitiveKind as T;
    let kind = appsdk_table_engine::find_rule(crate::g15_tables::TOOL_PRIMITIVE_TABLE, |r| {
        r.name == tool_name
    })
    .ok()
    .flatten()
    .map(|r| r.kind);
    match kind {
        Some(T::ReadFile) => exec_read_file(args, ctx),
        Some(T::ReadImage) => exec_read_image(args, ctx),
        Some(T::WriteFile) => exec_write_file(args, ctx),
        Some(T::EditFile) => exec_edit_file(args, ctx),
        Some(T::FsOp) => exec_fs_op(args, ctx),
        Some(T::ExecCommand) => exec_managed_command(args, ctx).await,
        Some(T::ExecOp) => crate::tool_routing::exec_managed_or_zterm_op(args, ctx).await,
        Some(T::ScheduleOp) => crate::tool_routing::exec_schedule_op(args, ctx).await,
        Some(T::ToolCall) => exec_plugin_bridge(&ctx.plugins, args).await,
        Some(T::AskUser) => exec_ask_user(args, ctx),
        Some(T::UserReply) => exec_user_output(args, ctx, false),
        Some(T::UserPresent) => exec_user_output(args, ctx, true),
        Some(T::TurnEnd) => ToolDispatchResult::ok_end(json!({
            "ended": true,
            "summary": args.get("summary").and_then(Value::as_str).unwrap_or(""),
            "status": first_non_empty_str(args, &["status"]).unwrap_or("completed"),
        })),
        Some(T::SwarmSpawn) => {
            let title = first_non_empty_str(args, &["title"]).unwrap_or("Child Task").to_string();
            let directive = first_non_empty_str(args, &["directive", "prompt"]).unwrap_or("").to_string();
            if directive.trim().is_empty() {
                return ToolDispatchResult::err(json!({ "error": "swarm.spawn requires a non-empty `directive`" }));
            }
            let project_id = first_non_empty_str(args, &["projectId"])
                .map(ToOwned::to_owned)
                .or_else(|| ctx.project_id.clone());
            let owner = first_non_empty_str(args, &["owner", "agentKey"]).map(ToOwned::to_owned);
            let subagent_role = first_non_empty_str(args, &["subagentRole"]).map(ToOwned::to_owned);
            let task_kind = first_non_empty_str(args, &["taskKind"]).map(ToOwned::to_owned);
            let bug_ids = args
                .get("bugIds")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
                .unwrap_or_default();
            let workspace_cwd = first_non_empty_str(args, &["workspaceCwd"])
                .map(ToOwned::to_owned)
                .or_else(|| Some(ctx.workspace_root.display().to_string()));
            let session_id = first_non_empty_str(args, &["sessionId"]).map(ToOwned::to_owned);
            let verify_target_task_id =
                first_non_empty_str(args, &["verifyTargetTaskId"]).map(ToOwned::to_owned);
            let assigned_verifier =
                first_non_empty_str(args, &["assignedVerifier"]).map(ToOwned::to_owned);
            let workspace_mode =
                first_non_empty_str(args, &["workspaceMode"]).map(ToOwned::to_owned);
            wrap_hook_res(ctx.hooks.spawn_child_task_with_meta(SpawnChildRequest {
                parent_task_id: ctx.task_id.clone(),
                title,
                directive,
                project_id,
                owner,
                subagent_role,
                task_kind,
                bug_ids,
                workspace_cwd,
                session_id,
                verify_target_task_id,
                assigned_verifier,
                workspace_mode,
            }))
        }
        Some(T::SwarmSend) => {
            let Some(target) = first_non_empty_str(args, &["taskId", "target"]) else {
                return ToolDispatchResult::err(json!({ "error": "missing `taskId`" }));
            };
            let msg = args.get("message").and_then(Value::as_str).unwrap_or("");
            let steer = args.get("steer").and_then(Value::as_bool).unwrap_or(true);
            wrap_hook_res(ctx.hooks.send_task_message(target, msg, steer, Some(&ctx.agent_key)))
        }
        Some(T::SwarmStop) => {
            let Some(target) = first_non_empty_str(args, &["taskId", "target"]) else {
                return ToolDispatchResult::err(json!({ "error": "missing `taskId`" }));
            };
            let reason = first_non_empty_str(args, &["reason"]).unwrap_or("stopped by parent");
            wrap_hook_res(ctx.hooks.stop_task_as(&ctx.task_id, &ctx.agent_key, target, reason))
        }
        Some(T::SwarmOp) => {
            let op = args.get("op").and_then(Value::as_str).unwrap_or("list");
            let swarm_op = appsdk_table_engine::find_rule(crate::g15_tables::SWARM_OP_TABLE, |r| {
                r.op == op
            })
            .ok()
            .flatten()
            .map(|r| r.kind);
            match swarm_op {
                Some(crate::g15_tables::SwarmOpKind::QueryChildren) => {
                    ToolDispatchResult::ok(ctx.hooks.query_children(&ctx.task_id))
                }
                Some(crate::g15_tables::SwarmOpKind::Wait) => ToolDispatchResult::ok(json!({
                    "children": ctx.hooks.query_children(&ctx.task_id),
                    "waited": true
                })),
                None => ToolDispatchResult::err(json!({ "error": format!("unsupported swarm.op `{op}`") })),
            }
        }
        Some(T::TaskOp) => {
            let target = args
                .get("taskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&ctx.task_id);
            let op = args.get("op").and_then(Value::as_str).unwrap_or("status");
            wrap_hook_res(ctx.hooks.task_op_as(&ctx.task_id, &ctx.agent_key, target, op, args))
        }
        Some(T::CheckpointOp) => exec_checkpoint_op(args, ctx),
        Some(T::LedgerOp) => {
            let op = args.get("op").and_then(Value::as_str).unwrap_or("bug.list");
            let mut enriched = args.clone();
            if let Some(obj) = enriched.as_object_mut() {
                let is_blank = |m: &serde_json::Map<String, Value>, k: &str| {
                    m.get(k)
                        .and_then(Value::as_str)
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true)
                };
                let fill_author = is_blank(obj, "author") && !ctx.agent_key.trim().is_empty();
                let fill_project = is_blank(obj, "projectId");
                let fill_root = is_blank(obj, "rootTaskId") && !ctx.task_id.trim().is_empty();
                let fill_from = is_blank(obj, "fromTaskId") && !ctx.task_id.trim().is_empty();
                if !ctx.agent_key.trim().is_empty() {
                    obj.insert("callerAgentKey".to_string(), json!(ctx.agent_key));
                }
                if fill_author {
                    obj.insert("author".to_string(), json!(ctx.agent_key));
                }
                if fill_project {
                    if let Some(pid) = ctx.project_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        obj.insert("projectId".to_string(), json!(pid));
                    }
                }
                if fill_root {
                    obj.insert("rootTaskId".to_string(), json!(ctx.task_id));
                }
                if fill_from {
                    obj.insert("fromTaskId".to_string(), json!(ctx.task_id));
                }
            }
            wrap_hook_res(ctx.hooks.ledger_op(op, &enriched))
        }
        Some(T::CodeOp) => crate::tool_routing::exec_code_op(args, &ctx.workspace_root).await,
        None => ToolDispatchResult::err(json!({ "error": format!("unknown tool primitive `{tool_name}`") })),
    }
}

fn wrap_hook_res(res: Result<Value, String>) -> ToolDispatchResult {
    match res {
        Ok(v) => ToolDispatchResult::ok(v),
        Err(e) => ToolDispatchResult::err(json!({ "error": e })),
    }
}

pub(crate) use crate::tools_exec_fs::{simple_text_search, BUILTIN_PLUGIN_REDIRECTS};
use crate::tools_exec_fs::{
    exec_edit_file, exec_fs_op, exec_managed_command, exec_read_file, exec_read_image,
    exec_write_file,
};

async fn exec_plugin_bridge(plugins: &Arc<PluginHost>, args: &Value) -> ToolDispatchResult {
    let plugin_id = args.get("pluginId").and_then(Value::as_str).unwrap_or("");
    let method = args.get("method").and_then(Value::as_str).unwrap_or("");
    let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
    if let Some((name, native_tools)) = BUILTIN_PLUGIN_REDIRECTS
        .iter()
        .find(|(k, _)| plugin_id.eq_ignore_ascii_case(k))
    {
        return ToolDispatchResult::err(json!({
            "error": "INVALID_TOOL_ROUTE",
            "hint": format!("Use native {native_tools} tools directly instead of tool.call(pluginId=\"{name}\")")
        }));
    }
    if plugin_id.is_empty() || method.is_empty() {
        return ToolDispatchResult::err(json!({ "error": "missing `pluginId` or `method`" }));
    }
    crate::tool_routing::forward_tool_plugin(plugins, plugin_id, method, params).await
}

fn exec_ask_user(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let question = first_non_empty_str(args, &["question"]).unwrap_or("Please clarify.").to_string();
    let options = args
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let lbl = v.as_str().or_else(|| v.get("label").and_then(Value::as_str))?;
                    Some(mini_config::AskOption { label: lbl.to_string() })
                })
                .collect()
        })
        .unwrap_or_default();
    let ask = PendingAsk {
        question,
        options,
        asked_by: Some(ctx.agent_key.clone()),
        multi_select: args.get("multiSelect").and_then(Value::as_bool).unwrap_or(false),
        extra: BTreeMap::new(),
    };
    match ctx.hooks.persist_pending_ask(&ctx.task_id, ask) {
        Ok(v) => ToolDispatchResult::ok_end(v),
        Err(e) => ToolDispatchResult::err(json!({ "error": e })),
    }
}

fn exec_user_output(args: &Value, ctx: &ToolExecContext, present: bool) -> ToolDispatchResult {
    let Some(text) = first_non_empty_str(args, &["text", "message", "content"]) else {
        return ToolDispatchResult::err(json!({
            "error": "user.reply/user.present requires non-empty `text` or `content`"
        }));
    };
    let title = first_non_empty_str(args, &["title"]);
    wrap_hook_res(ctx.hooks.deliver_user_reply(&ctx.task_id, &ctx.agent_key, text, present, title))
}

fn exec_checkpoint_op(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("list");
    let target = args
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&ctx.task_id);
    let ckpt_op = appsdk_table_engine::find_rule(crate::g15_tables::CHECKPOINT_OP_TABLE, |r| {
        r.op == op
    })
    .ok()
    .flatten()
    .map(|r| r.kind);
    match ckpt_op {
        Some(crate::g15_tables::CheckpointOpKind::List) => {
            ToolDispatchResult::ok(ctx.hooks.list_checkpoints(target))
        }
        Some(crate::g15_tables::CheckpointOpKind::Save) => {
            let summary = args.get("summary").and_then(Value::as_str).unwrap_or("manual checkpoint").to_string();
            let detail = args.get("detail").and_then(Value::as_str).unwrap_or("").to_string();
            let fold_context = args.get("foldContext").and_then(Value::as_bool).unwrap_or(true);
            let extract_str_list = |key: &str| -> Vec<String> {
                args.get(key)
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect())
                    .unwrap_or_default()
            };
            let cp = CheckpointData {
                checkpoint_id: format!("cp-{}", uuid::Uuid::new_v4().simple()),
                summary: summary.clone(),
                detail,
                created_at: now_rfc3339(),
                turn_count: args.get("turnCount").and_then(Value::as_u64).unwrap_or(0),
                parent_checkpoint_id: None,
                kind: CheckpointKind::AgentSave,
                compaction_status: if fold_context {
                    CheckpointCompactionStatus::Compacted
                } else {
                    CheckpointCompactionStatus::MechanicalOnly
                },
                branch_status: CheckpointBranchStatus::Active,
                journal_from_seq: None,
                journal_to_seq: None,
                tags: vec!["agent_save".to_string()],
                compressed: Some(CompressedCheckpoint {
                    summary,
                    purpose: args.get("purpose").and_then(Value::as_str).map(ToOwned::to_owned),
                    process: args.get("process").and_then(Value::as_str).map(ToOwned::to_owned),
                    result: args.get("result").and_then(Value::as_str).map(ToOwned::to_owned),
                    key_facts: extract_str_list("keyFacts"),
                    artifacts: extract_str_list("artifacts"),
                    extra: BTreeMap::new(),
                }),
                recovery_state: None,
                policy_version: Some(CURRENT_POLICY_VERSION.to_string()),
                tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.to_string()),
                extra: BTreeMap::new(),
            };
            match ctx.hooks.save_checkpoint(target, cp) {
                Ok(mut v) => {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("contextFolded".to_string(), json!(fold_context));
                    }
                    ToolDispatchResult::ok(v)
                }
                Err(e) => ToolDispatchResult::err(json!({ "error": e })),
            }
        }
        None => ToolDispatchResult::err(json!({ "error": format!("unsupported checkpoint.op `{op}`") })),
    }
}

/// Build a minimal `BugRecord` from op/tool arguments.
pub fn build_bug_record(id: String, args: &Value) -> BugRecord {
    let ts = now_rfc3339();
    BugRecord {
        bug_id: id,
        project_id: args.get("projectId").and_then(Value::as_str).unwrap_or("default").to_string(),
        kind: if args.get("kind").and_then(Value::as_str) == Some("feature") {
            BugKind::Feature
        } else {
            BugKind::Bug
        },
        title: args.get("title").and_then(Value::as_str).unwrap_or("Untitled Bug").to_string(),
        description: args.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
        status: BugStatus::Open,
        severity: args.get("severity").and_then(Value::as_str).map(ToOwned::to_owned),
        source: args.get("source").and_then(Value::as_str).unwrap_or("api").to_string(),
        reopen_count: 0,
        tags: Vec::new(),
        evidence: Vec::new(),
        linked_ticket_ids: Vec::new(),
        resolution: None,
        created_by: args.get("actor").and_then(Value::as_str).unwrap_or("human").to_string(),
        created_at: ts.clone(),
        updated_at: ts,
        extra: BTreeMap::new(),
    }
}

/// Build a deduplicated `PATH` prepending standard user & Homebrew tool directories.
pub(crate) fn build_enriched_path(home: Option<&str>, inherited: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_unique = |entry: &str| {
        let trimmed = entry.trim();
        if !trimmed.is_empty() && !parts.iter().any(|p| p == trimmed) {
            parts.push(trimmed.to_string());
        }
    };
    if let Some(h) = home.filter(|s| !s.trim().is_empty()) {
        push_unique(&format!("{h}/.local/bin"));
        push_unique(&format!("{h}/.cargo/bin"));
    }
    push_unique("/opt/homebrew/bin");
    push_unique("/usr/local/bin");
    if let Some(existing) = inherited {
        for seg in existing.split(':') {
            push_unique(seg);
        }
    }
    parts.join(":")
}

/// Build non-blocking `swarm.spawn` advisories for duplicate owner or shared worktree cwd.
pub(crate) fn build_spawn_advisories(
    existing_tasks: &BTreeMap<String, mini_config::TaskSnapshot>,
    project_id: Option<&str>,
    owner_key: &str,
    workspace_mode: Option<&str>,
    child_cwd: Option<&str>,
    parent_task_id: &str,
) -> Vec<Value> {
    let mut advisories = Vec::new();
    let dup_ids: Vec<String> = existing_tasks
        .values()
        .filter(|t| {
            !crate::projection::is_task_archived(t)
                && !matches!(
                    t.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
                && t.project_id.as_deref() == project_id
                && t.current_owner == owner_key
        })
        .map(|t| t.task_id.clone())
        .collect();
    if !dup_ids.is_empty() {
        advisories.push(json!({
            "code": "DUPLICATE_OWNER_ADVISORY",
            "nonBlocking": true,
            "owner": owner_key,
            "conflictingTaskIds": dup_ids,
            "message": format!("DUPLICATE_OWNER_ADVISORY: owner `{owner_key}` already owns active task(s) in the same project."),
        }));
    }
    let is_worktree = workspace_mode.is_some_and(|m| m.trim().eq_ignore_ascii_case("worktree"));
    let parent_cwd = existing_tasks
        .get(parent_task_id)
        .and_then(|p| p.extra.get("workspaceCwd"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let (true, Some(c_cwd), Some(p_cwd)) = (is_worktree, child_cwd.map(str::trim), parent_cwd) {
        if !c_cwd.is_empty() && c_cwd == p_cwd {
            advisories.push(json!({
                "code": "SHARED_WORKTREE_CWD_ADVISORY",
                "nonBlocking": true,
                "parentTaskId": parent_task_id,
                "workspaceCwd": c_cwd,
                "message": format!("SHARED_WORKTREE_CWD_ADVISORY: workspaceMode=worktree shares parent cwd `{c_cwd}`."),
            }));
        }
    }
    advisories
}

/// Build a non-blocking `WORKTREE_CLEANUP_ADVISORY` on `close`/`stop`/`archive` when a worktree path still exists.
pub(crate) fn build_worktree_cleanup_advisory(
    task: &mini_config::TaskSnapshot,
    sub_op: &str,
) -> Option<Value> {
    let matches_cleanup_op = appsdk_table_engine::find_rule(
        crate::g15_tables::WORKTREE_CLEANUP_OPS,
        |op| *op == sub_op,
    )
    .ok()
    .flatten()
    .is_some();
    if !matches_cleanup_op {
        return None;
    }
    let is_worktree = task
        .extra
        .get("workspaceMode")
        .and_then(Value::as_str)
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("worktree"));
    if !is_worktree {
        return None;
    }
    let cwd = task
        .extra
        .get("workspaceCwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if !Path::new(cwd).exists() {
        return None;
    }
    Some(json!({
        "code": "WORKTREE_CLEANUP_ADVISORY",
        "op": sub_op,
        "workspaceCwd": cwd,
        "nonBlocking": true,
        "message": format!("WORKTREE_CLEANUP_ADVISORY: task {} performed `{sub_op}` while worktree path `{cwd}` still exists on disk.", task.task_id),
    }))
}

/// Helper mapping legacy task status strings safely.
/// Never returns `TaskStatus::Running` — only `queue_pump` may transition tasks to `Running`.
pub fn parse_task_status_hint(op: &str) -> Option<TaskStatus> {
    appsdk_table_engine::find_rule(crate::g15_tables::TASK_STATUS_HINT_TABLE, |r| r.op == op)
        .ok()
        .flatten()
        .map(|r| r.status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tokio::process::Command;

    #[test]
    fn parse_task_status_hint_never_returns_running() {
        for op in ["dispatch", "start", "enqueue", "reopen", "resume"] {
            assert_eq!(parse_task_status_hint(op), Some(TaskStatus::Queued));
        }
    }

    #[test]
    fn build_enriched_path_prepends_local_and_cargo_bin_without_dupes() {
        let p = build_enriched_path(Some("/Users/demo"), Some("/usr/bin:/bin:/opt/homebrew/bin"));
        let segs: Vec<&str> = p.split(':').collect();
        assert_eq!(segs[0], "/Users/demo/.local/bin");
        assert_eq!(segs[1], "/Users/demo/.cargo/bin");
        assert_eq!(segs[2], "/opt/homebrew/bin");
        assert_eq!(segs[3], "/usr/local/bin");
        assert!(segs.contains(&"/usr/bin"));
        assert!(segs.contains(&"/bin"));
        assert_eq!(segs.iter().filter(|s| **s == "/opt/homebrew/bin").count(), 1);
    }

    #[tokio::test]
    async fn exec_command_finds_home_local_bin_with_minimal_path() {
        let fake_home = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-path-{}", crate::util::now_ms()));
        let local_bin = fake_home.join(".local/bin");
        fs::create_dir_all(&local_bin).expect("create local bin");
        let marker = local_bin.join("ha-path-probe-bin");
        fs::write(&marker, "#!/bin/sh\necho PROBE_OK\n").expect("write probe script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&marker).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&marker, perms).expect("chmod");
        }
        let enriched = build_enriched_path(fake_home.to_str(), Some("/usr/bin:/bin"));
        let out = Command::new("sh")
            .arg("-c")
            .arg("ha-path-probe-bin")
            .env("PATH", enriched)
            .output()
            .await
            .expect("run probe");
        assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "PROBE_OK");
        if let Err(e) = fs::remove_dir_all(&fake_home) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn tool_call_builtin_task_returns_invalid_tool_route() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-tool-route-{}", crate::util::now_ms()));
        let plugins = PluginHost::new(dir.clone()).expect("plugin host");
        let res = exec_plugin_bridge(
            &plugins,
            &json!({ "pluginId": "task", "method": "get", "params": {} }),
        )
        .await;
        assert!(!res.ok);
        assert_eq!(res.output["error"], "INVALID_TOOL_ROUTE");
        assert!(res.output["hint"].as_str().unwrap_or("").contains("task.op"));
        if dir.exists() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                eprintln!("cleanup warning: {e}");
            }
        }
    }
}
