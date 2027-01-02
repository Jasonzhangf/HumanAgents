//! Declarative SESE Reasoning DAG Executor, zero-copy `Arc` Handle Arena,
//! delegating host safety and tool execution cleanly to `crate::tools`.

use crate::declarative_host::{validate_dag_json, DeclarativeSnapshot};
use crate::plugin_host::PluginHost;
use crate::util::{now_ms, now_rfc3339};
use mini_config::{
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION, TOOL_SCHEMA_V2_MANIFEST,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::time::{sleep, Duration};

pub use crate::tools::{check_command_safety, check_path_safety};

/// Opaque lightweight handle passed between DAG nodes without cloning payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ArenaHandle(pub u64);

/// Zero-copy `Arc` storage arena shared across nodes in a single DAG execution.
#[derive(Default)]
pub struct HandleArena {
    next: u64,
    slots: BTreeMap<u64, Arc<dyn Any + Send + Sync>>,
}

impl HandleArena {
    pub fn insert<T: Send + Sync + 'static>(&mut self, value: T) -> ArenaHandle {
        self.next = self.next.saturating_add(1);
        let id = self.next;
        self.slots.insert(id, Arc::new(value));
        ArenaHandle(id)
    }

    pub fn insert_arc<T: Send + Sync + 'static>(&mut self, value: Arc<T>) -> ArenaHandle {
        self.next = self.next.saturating_add(1);
        let id = self.next;
        self.slots.insert(id, value);
        ArenaHandle(id)
    }

    pub fn get<T: Send + Sync + 'static>(&self, handle: ArenaHandle) -> Option<Arc<T>> {
        self.slots
            .get(&handle.0)
            .and_then(|v| Arc::clone(v).downcast::<T>().ok())
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Configured provider mode for LLM inference routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderMode {
    Plugin,
    FakeEcho,
}

impl ProviderMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fake" | "echo" | "mock" => Self::FakeEcho,
            _ => Self::Plugin,
        }
    }
}

/// Input payload for executing one declarative reasoning turn.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRequest {
    pub task_id: String,
    pub message: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    #[serde(default)]
    pub delay_ms: Option<u64>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallSpec>,
    #[serde(default)]
    pub estimated_context_tokens: Option<usize>,
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
}

fn default_role() -> String {
    "explicit".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallSpec {
    pub tool_call_id: String,
    pub name: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagStepTrace {
    pub node_id: String,
    pub operator: String,
    pub handle_id: u64,
    pub duration_ms: u64,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecReceipt {
    pub tool_call_id: String,
    pub tool: String,
    pub ok: bool,
    pub output: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnOutcome {
    pub ok: bool,
    pub task_id: String,
    pub reply: String,
    pub backend_used: String,
    pub pinned_bundle_version: String,
    pub pinned_bundle_revision: u64,
    pub dag_id: String,
    pub dag_version: String,
    pub context_pressure_pct: u8,
    pub checkpoint_rotated: bool,
    pub policy_version: String,
    pub tool_schema_version: String,
    pub arena_handles_allocated: usize,
    pub steps: Vec<DagStepTrace>,
    pub tool_receipts: Vec<ToolExecReceipt>,
    pub started_at_ms: u64,
    pub completed_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TurnExecError {
    pub code: &'static str,
    pub plugin_id: Option<String>,
    pub message: String,
}

/// Execute SESE `reasoning_turn.graph.json` against a pinned `Arc<DeclarativeSnapshot>`.
pub async fn execute_reasoning_turn(
    pinned: Arc<DeclarativeSnapshot>,
    plugin_host: Arc<PluginHost>,
    provider_mode: ProviderMode,
    req: TurnRequest,
) -> Result<TurnOutcome, TurnExecError> {
    let started_at_ms = now_ms();
    let graph = pinned
        .graphs
        .get("reasoning_turn.graph.json")
        .ok_or_else(|| TurnExecError {
            code: "MISSING_REASONING_DAG",
            plugin_id: None,
            message: "reasoning_turn.graph.json missing in pinned snapshot".to_string(),
        })?;
    let validated = validate_dag_json(graph, "reasoning_turn.graph.json").map_err(|e| {
        TurnExecError {
            code: "INVALID_REASONING_DAG",
            plugin_id: None,
            message: e,
        }
    })?;

    let mut op_by_node: BTreeMap<String, String> = BTreeMap::new();
    if let Some(nodes) = graph.get("nodes").and_then(Value::as_array) {
        for n in nodes {
            if let (Some(id), Some(op)) = (
                n.get("id").and_then(Value::as_str),
                n.get("operator").and_then(Value::as_str),
            ) {
                op_by_node.insert(id.to_string(), op.to_string());
            }
        }
    }

    let mut arena = HandleArena::default();
    let mut steps = Vec::with_capacity(validated.topo_order.len());
    let mut reply = String::new();
    let mut backend_used = String::new();
    let mut context_pressure_pct = 0u8;
    let mut checkpoint_rotated = false;
    let mut tool_receipts = Vec::new();
    let mut approved_tools: Vec<ToolCallSpec> = Vec::new();
    let mut prompt_handle: Option<ArenaHandle> = None;

    for node_id in &validated.topo_order {
        let t0 = now_ms();
        let operator = op_by_node
            .get(node_id)
            .cloned()
            .unwrap_or_else(|| "mini.reasoning.unknown".to_string());

        let dag_op = appsdk_table_engine::find_rule(crate::g15_tables::REASONING_DAG_OP_TABLE, |r| {
            r.operator == operator.as_str()
        })
        .ok()
        .flatten()
        .map(|r| r.kind);
        let (handle, summary) = match dag_op {
            Some(crate::g15_tables::ReasoningDagOp::AdmitTurnBudget) => {
                let win = req.context_window_tokens.unwrap_or(128_000).max(1);
                let est = req
                    .estimated_context_tokens
                    .unwrap_or_else(|| req.message.len().saturating_div(4).max(64));
                context_pressure_pct = ((est.saturating_mul(100)) / win).min(100) as u8;
                let band = mini_operators::eval_context_pressure(context_pressure_pct)
                    .unwrap_or(mini_config::ContextPressureBand::Normal);
                checkpoint_rotated =
                    context_pressure_pct >= pinned.bundle.reasoning_dag.compact_threshold_percent;
                let h = arena.insert(json!({
                    "taskId": req.task_id,
                    "role": req.role,
                    "contextPressurePct": context_pressure_pct,
                    "band": band,
                    "rotate": checkpoint_rotated,
                }));
                (
                    h,
                    format!(
                        "budget admitted (pressure={context_pressure_pct}%, rotate={checkpoint_rotated})"
                    ),
                )
            }
            Some(crate::g15_tables::ReasoningDagOp::AssemblePrefixTail) => {
                let prefix = pinned
                    .bundle
                    .role_prompts
                    .get(&req.role)
                    .map(|r| r.system_prefix.clone())
                    .unwrap_or_else(|| "Default coordinator prefix.".to_string());
                let h = arena.insert_arc(Arc::new(json!({
                    "bpPrefix": prefix,
                    "tail": req.message,
                    "policyVersion": CURRENT_POLICY_VERSION,
                    "toolSchemaVersion": CURRENT_TOOL_SCHEMA_VERSION,
                    "pinnedRevision": pinned.revision,
                })));
                prompt_handle = Some(h);
                (
                    h,
                    format!("prefix pinned (role={}, rev={})", req.role, pinned.revision),
                )
            }
            Some(crate::g15_tables::ReasoningDagOp::InvokeBackendPlugin) => {
                if let Some(delay) = req.delay_ms.filter(|d| *d > 0) {
                    sleep(Duration::from_millis(delay.min(30_000))).await;
                }
                let prompt_val = prompt_handle
                    .and_then(|h| arena.get::<Value>(h))
                    .map(|arc| (*arc).clone())
                    .unwrap_or_else(|| json!({ "tail": req.message }));

                let mut preferred = vec![pinned.bundle.reasoning_dag.default_backend_plugin.clone()];
                for fb in &pinned.bundle.reasoning_dag.fallback_backend_plugins {
                    if !preferred.contains(fb) {
                        preferred.push(fb.clone());
                    }
                }
                if let Some(pid) = plugin_host.active_backend_plugin(&preferred).await {
                    let method = if pid == "plugin-http-llm" {
                        "llm.complete"
                    } else {
                        "backend.complete"
                    };
                    let rpc_params = json!({
                        "taskId": req.task_id,
                        "prompt": req.message,
                        "systemPrefix": prompt_val.get("bpPrefix").and_then(Value::as_str).unwrap_or(""),
                        "maxTokens": pinned.bundle.reasoning_dag.max_output_tokens,
                        "bundleVersion": pinned.version,
                        "bundleRevision": pinned.revision,
                    });
                    match plugin_host
                        .call_rpc(&pid, method, rpc_params, Duration::from_secs(30))
                        .await
                    {
                        Ok(res) => {
                            reply = res
                                .get("text")
                                .or_else(|| res.get("reply"))
                                .or_else(|| res.get("content"))
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                                .unwrap_or_else(|| res.to_string());
                            backend_used = pid;
                        }
                        Err(err) if provider_mode == ProviderMode::FakeEcho => {
                            backend_used = "kernel-echo-fallback".to_string();
                            reply = format!(
                                "[echo rev={} ver={}] {} (plugin err: {})",
                                pinned.revision, pinned.version, req.message, err
                            );
                        }
                        Err(err) => {
                            return Err(TurnExecError {
                                code: "BACKEND_RPC_FAILED",
                                plugin_id: Some(pid),
                                message: err,
                            });
                        }
                    }
                } else if provider_mode == ProviderMode::FakeEcho {
                    backend_used = "kernel-echo".to_string();
                    reply = format!(
                        "[echo rev={} ver={} graph={}] {}",
                        pinned.revision,
                        pinned.version,
                        pinned.bundle.reasoning_dag.graph_id,
                        req.message
                    );
                } else {
                    return Err(TurnExecError {
                        code: "PLUGIN_UNAVAILABLE",
                        plugin_id: Some(pinned.bundle.reasoning_dag.default_backend_plugin.clone()),
                        message: format!(
                            "no ExecutionBackend plugin loaded (checked {:?})",
                            preferred
                        ),
                    });
                }
                let h = arena.insert(json!({ "backend": backend_used, "replyLen": reply.len() }));
                (h, format!("backend={backend_used} reply_bytes={}", reply.len()))
            }
            Some(crate::g15_tables::ReasoningDagOp::AdjudicateToolMask) => {
                let normalized_role = crate::g15_tables::normalize_runtime_role(&req.role);
                let role_allowed = pinned
                    .bundle
                    .role_prompts
                    .get(normalized_role)
                    .map(|r| r.allowed_tools.clone())
                    .unwrap_or_default();
                let mut denied = 0usize;
                for tc in &req.tool_calls {
                    let known = TOOL_SCHEMA_V2_MANIFEST.iter().any(|t| t.name == tc.name);
                    let mask_ok = known && !role_allowed.is_empty() && role_allowed.contains(&tc.name);
                    let matrix_ok = if mask_ok {
                        let has_row = appsdk_table_engine::find_rule(
                            mini_config::PERMISSION_MATRIX,
                            |row| row.actor == normalized_role && row.channel == "tool" && row.target == tc.name,
                        )
                        .ok()
                        .flatten()
                        .is_some();
                        if has_row {
                            let wire = mini_operators::PermissionWire::new(
                                normalized_role,
                                "tool",
                                &tc.name,
                                false,
                                false,
                            );
                            mini_operators::perm_authorize_matrix(
                                &mini_operators::DEFAULT_PERMISSION_POLICY,
                                wire,
                            )
                            .is_ok()
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    let permitted = mask_ok && matrix_ok;
                    if permitted {
                        approved_tools.push(tc.clone());
                    } else {
                        denied += 1;
                        tool_receipts.push(ToolExecReceipt {
                            tool_call_id: tc.tool_call_id.clone(),
                            tool: tc.name.clone(),
                            ok: false,
                            output: json!({
                                "error": if known { "TOOL_MASK_DENIED" } else { "UNKNOWN_TOOL_PRIMITIVE" }
                            }),
                        });
                    }
                }
                let h = arena.insert(json!({ "approved": approved_tools.len(), "denied": denied }));
                (h, format!("approved={} denied={denied}", approved_tools.len()))
            }
            Some(crate::g15_tables::ReasoningDagOp::ExecuteIdempotentTools) => {
                let ws_root = req
                    .workspace_root
                    .clone()
                    .unwrap_or_else(|| plugin_host.data_root().to_path_buf());
                for tc in &approved_tools {
                    let (ok, output) =
                        execute_tool_primitive(&tc.name, &tc.args, &ws_root, &plugin_host).await;
                    tool_receipts.push(ToolExecReceipt {
                        tool_call_id: tc.tool_call_id.clone(),
                        tool: tc.name.clone(),
                        ok,
                        output,
                    });
                }
                let h = arena.insert(json!({ "executed": approved_tools.len() }));
                (h, format!("executed={} tool(s)", approved_tools.len()))
            }
            Some(crate::g15_tables::ReasoningDagOp::SettleTurnCheckpoint) => {
                let h = arena.insert(json!({
                    "settledAt": now_rfc3339(),
                    "policyVersion": CURRENT_POLICY_VERSION,
                    "toolSchemaVersion": CURRENT_TOOL_SCHEMA_VERSION,
                    "rotated": checkpoint_rotated,
                }));
                (
                    h,
                    format!(
                        "settled (policy={CURRENT_POLICY_VERSION}, rotated={checkpoint_rotated})"
                    ),
                )
            }
            None => {
                let h = arena.insert(json!({ "customOperator": operator }));
                (h, format!("custom operator {operator}"))
            }
        };

        steps.push(DagStepTrace {
            node_id: node_id.clone(),
            operator,
            handle_id: handle.0,
            duration_ms: now_ms().saturating_sub(t0),
            summary,
        });
    }

    Ok(TurnOutcome {
        ok: true,
        task_id: req.task_id,
        reply,
        backend_used,
        pinned_bundle_version: pinned.version.clone(),
        pinned_bundle_revision: pinned.revision,
        dag_id: validated.id,
        dag_version: validated.version,
        context_pressure_pct,
        checkpoint_rotated,
        policy_version: CURRENT_POLICY_VERSION.to_string(),
        tool_schema_version: CURRENT_TOOL_SCHEMA_VERSION.to_string(),
        arena_handles_allocated: arena.len(),
        steps,
        tool_receipts,
        started_at_ms,
        completed_at_ms: now_ms(),
    })
}

/// Thin standalone helper delegating to `tools::execute_tool_v2` using a lightweight noop hook.
pub async fn execute_tool_primitive(
    tool_name: &str,
    args: &Value,
    workspace_root: &Path,
    plugin_host: &Arc<PluginHost>,
) -> (bool, Value) {
    struct StandaloneHooks;
    impl crate::tools::ToolRuntimeHooks for StandaloneHooks {
        fn spawn_child_task(&self, _: &str, _: String, _: String, _: Option<String>, _: Option<String>) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
        fn send_task_message(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
        fn stop_task(&self, _: &str, _: &str) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
        fn query_children(&self, p: &str) -> Value {
            json!({ "parentTaskId": p, "children": [] })
        }
        fn task_op(&self, _: &str, _: &str, _: &Value) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
        fn persist_pending_ask(&self, task_id: &str, ask: mini_config::PendingAsk) -> Result<Value, String> {
            Ok(json!({ "requiresHuman": true, "taskId": task_id, "pendingAsk": ask }))
        }
        fn deliver_user_reply(&self, task_id: &str, _: &str, text: &str, present: bool, title: Option<&str>) -> Result<Value, String> {
            Ok(json!({ "delivered": true, "taskId": task_id, "present": present, "title": title, "text": text }))
        }
        fn save_checkpoint(&self, _: &str, _: mini_config::CheckpointData) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
        fn list_checkpoints(&self, task_id: &str) -> Value {
            json!({ "taskId": task_id, "checkpoints": [] })
        }
        fn ledger_op(&self, _: &str, _: &Value) -> Result<Value, String> {
            Err("requires MiniRuntime context".to_string())
        }
    }

    let ctx = crate::tools::ToolExecContext {
        task_id: "standalone".to_string(),
        agent_key: "global:ceo".to_string(),
        project_id: None,
        workspace_root: workspace_root.to_path_buf(),
        data_root: plugin_host.data_root().to_path_buf(),
        plugins: Arc::clone(plugin_host),
        exec_jobs: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        hooks: Arc::new(StandaloneHooks),
    };
    let res = crate::tools::execute_tool_v2(tool_name, args, &ctx).await;
    (res.ok, res.output)
}
