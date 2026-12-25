//! Pluggable runtime extension host contracts for external CLI inference backends (`agy`, `pi`)
//! and peripheral edge gateways (`qqbot`).
//!
//! Keeps `ha-runtime` core 100% free of concrete third-party bot/CLI implementations and
//! independent of `ha-plugins` at the Cargo dependency level.

use crate::KernelRuntime;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s5_turn_context_plan::{FoldCommitReceipt, PreloadedSwarmInputEntry};
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, ImageAttachment, KernelError, ModelEndpointConfig,
    ModelMessage, ModelRequest, ModelUsage, SandboxMode, TaskSnapshot, ToolCall, ToolDefinition,
    ToolResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::BTreeMap;
use std::future::Future;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use tokio::sync::watch;

pub use ha_operators::subjects::s5_turn_context_plan::{
    PendingCheckpointRotation, RotationResult, StepBudgetPlan, TurnLayout,
};
pub use crate::PendingContextReset;

pub type PluginFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type PreparedExecutionRequest = Box<dyn Any + Send + Sync>;
pub type PreparedCliRequest = PreparedExecutionRequest;

/// Session persistence scope cleared when archiving/purging tasks or resetting design participants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionSessionClearScope<'a> {
    Agent(&'a str),
    Task(&'a str),
}
pub use ExecutionSessionClearScope as CliSessionClearScope;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundAttachment {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundPayload {
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub target_scope: String,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<QqbotInboundAttachment>,
    #[serde(default)]
    pub failed_attachments: Vec<Value>,
    #[serde(default)]
    pub message_ids: Vec<String>,
    #[serde(default)]
    pub newly_bound: bool,
    #[serde(default)]
    pub is_quote_reply: bool,
    #[serde(default)]
    pub quoted_address: Option<String>,
    #[serde(default)]
    pub quoted_text: Option<String>,
}

pub struct ExecutionContextPrepArgs<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub provider: &'a str,
    pub endpoint: &'a ModelEndpointConfig,
    pub mode: &'a str,
    pub role: ConsoleAgentRole,
    pub tools: &'a [ToolDefinition],
    pub layout: &'a mut TurnLayout,
    pub messages: &'a mut Vec<ModelMessage>,
    pub prompt: Option<&'a TransientPrompt>,
}
pub type CliContextPrepArgs<'a> = ExecutionContextPrepArgs<'a>;

pub struct ExecutionStreamStepArgs<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub endpoint: &'a ModelEndpointConfig,
    pub resolved_provider_id: &'a str,
    pub turn_file_changes: &'a mut Vec<FileChangeRecord>,
    pub prepared_request: &'a (dyn Any + Send + Sync),
    pub prompt_mode: String,
    pub effort: Option<String>,
    pub abort_rx: &'a mut watch::Receiver<bool>,
}
pub type CliStreamBranchArgs<'a> = ExecutionStreamStepArgs<'a>;

/// Dynamic resolution result returned by [`KernelRuntime::resolve_execution_backend`].
pub struct ResolvedExecutionBackend {
    pub id: &'static str,
    pub plugin: Arc<dyn ExecutionBackend>,
    pub prompt_mode: String,
    pub effort: Option<String>,
}

/// Unified narrow-waist contract for pluggable execution backends (`agy`, `pi`, and any future
/// backend registered at runtime without changing the core turn loop).
pub trait ExecutionBackend: Send + Sync {
    fn id(&self) -> &'static str;

    fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)>;

    fn clear_session(&self, data_root: &Path, scope: ExecutionSessionClearScope<'_>);

    fn prepare_turn<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        args: ExecutionContextPrepArgs<'a>,
    ) -> Result<PreparedExecutionRequest, RetryError>;

    fn stream_step<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        args: ExecutionStreamStepArgs<'a>,
    ) -> PluginFuture<'a, ControlFlow<(), RetryError>>;

    fn steer<'a>(
        &'a self,
        _rt: &'a KernelRuntime,
        _task_id: &'a str,
        _message: &'a str,
    ) -> PluginFuture<'a, Result<(), String>> {
        let id = self.id();
        Box::pin(async move { Err(format!("execution backend '{id}' does not support live steering")) })
    }

    fn abort<'a>(
        &'a self,
        _rt: &'a KernelRuntime,
        _task_id: &'a str,
    ) -> PluginFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn resolve_binary_path(&self) -> Result<PathBuf, String> {
        Err(format!(
            "execution backend '{}' does not expose a CLI binary path",
            self.id()
        ))
    }

    fn list_models(&self) -> PluginFuture<'_, Result<Vec<String>, String>> {
        let id = self.id();
        Box::pin(async move { Err(format!("execution backend '{id}' does not support listing models")) })
    }

    fn fetch_usage<'a>(
        &'a self,
        _target_model: Option<&'a str>,
    ) -> PluginFuture<'a, Result<Value, String>> {
        let id = self.id();
        Box::pin(async move { Err(format!("execution backend '{id}' does not support usage queries")) })
    }

    fn probe_model<'a>(
        &'a self,
        _model: &'a str,
        _effort: Option<&'a str>,
    ) -> PluginFuture<'a, Result<(String, u64), String>> {
        let id = self.id();
        Box::pin(async move { Err(format!("execution backend '{id}' does not support model probes")) })
    }

    fn invoke_single_turn<'a>(
        &'a self,
        _rt: &'a KernelRuntime,
        _req: &'a ModelRequest,
        _prompt_mode: &'a str,
        _effort: Option<&'a str>,
        _abort_rx: Option<&'a mut watch::Receiver<bool>>,
        _on_text_delta: &'a mut (dyn FnMut(&str) + Send),
    ) -> PluginFuture<'a, Result<(String, Option<ModelUsage>), RetryError>> {
        let id = self.id();
        Box::pin(async move {
            Err(RetryError {
                code: "provider.unsupported_backend".into(),
                message: format!("execution backend '{id}' does not support single-turn invocation"),
                retryable: false,
            })
        })
    }
}

/// Backward-compatible alias for [`ExecutionBackend`].
pub use ExecutionBackend as CliInferenceBackendPlugin;

/// Pluggable peripheral edge gateway contract (`"qqbot"`).
pub trait EdgeGatewayPlugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn status<'a>(&'a self, rt: &'a KernelRuntime) -> PluginFuture<'a, Value>;

    fn start_qr_pair<'a>(
        &'a self,
        rt: &'a KernelRuntime,
    ) -> PluginFuture<'a, Result<Value, String>>;

    fn cancel_qr_pair(&self, rt: &KernelRuntime) -> Value;

    fn generate_pair_code(&self, rt: &KernelRuntime) -> Result<Value, String>;

    fn start_gateway<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        daemon_port: u16,
    ) -> PluginFuture<'a, Result<Value, String>>;

    fn stop_gateway(&self, rt: &KernelRuntime) -> Value;

    fn select_bot<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        app_id: &'a str,
        daemon_port: u16,
    ) -> PluginFuture<'a, Result<Value, String>>;

    fn remove_bot<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        app_id: &'a str,
        daemon_port: u16,
    ) -> PluginFuture<'a, Result<Value, String>>;

    fn send<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        text: Option<&'a str>,
        image_path: Option<&'a str>,
        file_path: Option<&'a str>,
        file_name: Option<&'a str>,
    ) -> PluginFuture<'a, Result<Value, String>>;

    fn receive_inbound<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        payload: QqbotInboundPayload,
    ) -> PluginFuture<'a, Result<Value, KernelError>>;
}

#[derive(Default)]
pub struct RuntimePluginRegistry {
    cli_backends: RwLock<BTreeMap<&'static str, Arc<dyn ExecutionBackend>>>,
    edge_gateways: RwLock<BTreeMap<&'static str, Arc<dyn EdgeGatewayPlugin>>>,
}

impl RuntimePluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn stage_agy_message_images(
    data_root: &Path,
    task_id: &str,
    msg_idx: usize,
    images: &[ImageAttachment],
) -> Result<Option<String>, RetryError> {
    crate::turn_loop::context::stage_agy_message_images(data_root, task_id, msg_idx, images)
}

pub fn merge_bounded_turn_file_changes(
    dst: &mut Vec<FileChangeRecord>,
    incoming: &[FileChangeRecord],
) {
    crate::turn_loop::tool_exec::merge_bounded_turn_file_changes(dst, incoming);
}

pub fn exec_read_image_tool(
    ws_root: &Path,
    data_root: &Path,
    task_id: &str,
    call: &ToolCall,
) -> (ToolResult, Option<(ImageAttachment, String)>) {
    crate::turn_loop::tool_exec::exec_read_image_tool(ws_root, data_root, task_id, call)
}

impl KernelRuntime {
    pub fn register_execution_backend(&self, backend: Arc<dyn ExecutionBackend>) {
        self.plugins
            .cli_backends
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(backend.id(), backend);
    }

    pub fn register_cli_backend_plugin(&self, plugin: Arc<dyn ExecutionBackend>) {
        self.register_execution_backend(plugin);
    }

    pub fn register_edge_gateway_plugin(&self, plugin: Arc<dyn EdgeGatewayPlugin>) {
        self.plugins
            .edge_gateways
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin.id(), plugin);
    }

    pub fn registered_cli_backend_ids(&self) -> Vec<&'static str> {
        self.plugins
            .cli_backends
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    pub fn registered_edge_gateway_ids(&self) -> Vec<&'static str> {
        self.plugins
            .edge_gateways
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    pub fn execution_backend(&self, id: &str) -> Option<Arc<dyn ExecutionBackend>> {
        self.plugins
            .cli_backends
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn cli_backend_plugin(&self, id: &str) -> Option<Arc<dyn ExecutionBackend>> {
        self.execution_backend(id)
    }

    /// Dynamically resolves the registered [`ExecutionBackend`] whose endpoint marker matches
    /// `base_url`. Returns `None` for native HTTP/SSE endpoints or unregistered schemes.
    pub fn resolve_execution_backend(&self, base_url: &str) -> Option<ResolvedExecutionBackend> {
        let backends = self
            .plugins
            .cli_backends
            .read()
            .unwrap_or_else(|e| e.into_inner());
        backends.values().find_map(|plugin| {
            plugin
                .parse_endpoint_marker(base_url)
                .map(|(prompt_mode, effort)| ResolvedExecutionBackend {
                    id: plugin.id(),
                    plugin: Arc::clone(plugin),
                    prompt_mode,
                    effort,
                })
        })
    }

    pub fn edge_gateway_plugin(&self, id: &str) -> Option<Arc<dyn EdgeGatewayPlugin>> {
        self.plugins
            .edge_gateways
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub(crate) fn clear_cli_backend_session(
        &self,
        backend_id: &str,
        scope: CliSessionClearScope<'_>,
    ) {
        if let Some(plugin) = self.cli_backend_plugin(backend_id) {
            plugin.clear_session(&self.config.data_root, scope);
        }
    }

    pub(crate) fn clear_all_cli_backend_sessions(&self, scope: CliSessionClearScope<'_>) {
        let plugins: Vec<Arc<dyn CliInferenceBackendPlugin>> = self
            .plugins
            .cli_backends
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for plugin in plugins {
            plugin.clear_session(&self.config.data_root, scope);
        }
    }

    // --- Thin delegating EdgeGateway ("qqbot") facades ---

    pub async fn qqbot_status(&self) -> Value {
        let Some(plugin) = self.edge_gateway_plugin("qqbot") else {
            return json!({
                "ok": false,
                "pluginLoaded": false,
                "sdkInstalled": false,
                "hasCredentials": false,
                "gatewayConnected": false,
                "error": "edge gateway plugin 'qqbot' is not loaded",
            });
        };
        let mut st = plugin.status(self).await;
        if let Some(obj) = st.as_object_mut() {
            obj.insert("pluginLoaded".into(), Value::Bool(true));
        }
        st
    }

    pub async fn qqbot_start_qr_pair(&self) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.start_qr_pair(self).await
    }

    pub fn qqbot_cancel_qr_pair(&self) -> Value {
        let Some(plugin) = self.edge_gateway_plugin("qqbot") else {
            return json!({
                "ok": false,
                "pluginLoaded": false,
                "error": "edge gateway plugin 'qqbot' is not loaded",
            });
        };
        plugin.cancel_qr_pair(self)
    }

    pub fn qqbot_generate_pair_code(&self) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.generate_pair_code(self)
    }

    pub async fn qqbot_start_gateway(self: &Arc<Self>, daemon_port: u16) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.start_gateway(self, daemon_port).await
    }

    pub fn qqbot_stop_gateway(&self) -> Value {
        let Some(plugin) = self.edge_gateway_plugin("qqbot") else {
            return json!({
                "ok": false,
                "pluginLoaded": false,
                "error": "edge gateway plugin 'qqbot' is not loaded",
            });
        };
        plugin.stop_gateway(self)
    }

    pub async fn qqbot_select_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.select_bot(self, app_id, daemon_port).await
    }

    pub async fn qqbot_remove_bot(
        self: &Arc<Self>,
        app_id: &str,
        daemon_port: u16,
    ) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.remove_bot(self, app_id, daemon_port).await
    }

    pub async fn qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
    ) -> Result<Value, String> {
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin.send(self, text, image_path, file_path, file_name).await
    }

    pub async fn qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        let plugin = self.edge_gateway_plugin("qqbot").ok_or_else(|| {
            KernelError::Invalid("edge gateway plugin 'qqbot' is not loaded".into())
        })?;
        if let Some((approve, requested)) = parse_qq_approval_reply(&payload.text) {
            if let Some(task_id) = self.find_pending_human_approval_task(&requested) {
                let decision = if approve { "approve" } else { "reject" };
                let outcome = self
                    .resolve_task_approval_decision_with_scope(
                        &task_id,
                        decision,
                        "human",
                        Some("QQ 审批回复"),
                        Vec::new(),
                        ha_types::ApprovalChannel::Human,
                    )
                    .await;
                let reply = match outcome {
                    Ok(res) => format!(
                        "已{}：{}（{}）",
                        if approve { "批准" } else { "拒绝" },
                        res.task.snapshot.title,
                        task_id
                    ),
                    Err(err) => format!("处理审批失败（{task_id}）：{err}"),
                };
                if let Err(err) = plugin
                    .send(self, Some(&reply), None, None, None)
                    .await
                {
                    eprintln!("[ha-runtime][qqbot] approval reply send failed: {err}");
                }
                self.broadcast_update(
                    "qqbot.approval_reply",
                    json!({
                        "taskId": task_id,
                        "decision": decision,
                        "ok": outcome_is_ok(&reply),
                        "batchId": payload.batch_id,
                    }),
                );
                return Ok(json!({
                    "ok": true,
                    "approvalReply": true,
                    "taskId": task_id,
                    "decision": decision,
                    "reply": reply,
                }));
            }
        }
        plugin.receive_inbound(self, payload).await
    }

    fn find_pending_human_approval_task(&self, requested: &str) -> Option<String> {
        let requested = requested.trim().trim_start_matches('#').trim();
        if requested.is_empty() {
            return None;
        }
        let st = self.read_scheduler();
        let short = requested.strip_prefix("task-").unwrap_or(requested);
        st.tasks
            .values()
            .filter(|snap| {
                !snap.archived
                    && matches!(
                        snap.status,
                        ha_types::TaskStatus::Waiting | ha_types::TaskStatus::Blocked
                    )
            })
            .find(|snap| {
                let Some(ap) = snap
                    .pending_approval
                    .as_ref()
                    .filter(|a| a.requires_human && a.current_approver == "human")
                else {
                    return false;
                };
                let short_id = snap.task_id.strip_prefix("task-").unwrap_or(&snap.task_id);
                snap.task_id == requested
                    || short_id == short
                    || ap.approval_id == requested
                    || ap.approval_id.trim_start_matches("appr-") == short
            })
            .map(|snap| snap.task_id.clone())
    }

    // --- Narrow host bridges for ha-plugins ---

    pub fn http_client(&self) -> &reqwest::Client {
        &self.client
    }

    pub fn active_task_count(&self) -> usize {
        self.read_scheduler().active.len()
    }

    pub fn current_sandbox_mode(&self) -> SandboxMode {
        self.read_config().sandbox_mode
    }

    pub fn provider_custom_system_prompt(&self, provider_id: &str) -> Option<String> {
        self.read_provider()
            .provider_pool
            .get(provider_id)
            .and_then(|e| e.custom_system_prompt.clone())
    }

    pub fn is_task_inference_paused(&self, snap: &TaskSnapshot) -> bool {
        Self::is_task_inference_paused_in_state(&self.read_scheduler(), snap)
    }

    pub fn take_pending_context_reset_for_plugin(
        &self,
        task_id: &str,
    ) -> Option<PendingContextReset> {
        self.take_pending_context_reset(task_id)
    }

    pub fn report_cli_turn_failure(&self, task_id: &str, code: &str, message: &str) {
        self.report_turn_failure(task_id, code, message);
    }

    pub fn turn_tool_policy_for_plugin(
        &self,
        role: ConsoleAgentRole,
        task: Option<&TaskSnapshot>,
    ) -> ha_operators::fsm::TurnToolPolicy {
        self.turn_tool_policy(role, task)
    }

    pub fn preload_pending_swarm_inputs_for_plugin(
        &self,
        task_id: &str,
        layout: &TurnLayout,
    ) -> Result<(Vec<PreloadedSwarmInputEntry>, Option<u64>), KernelError> {
        self.preload_pending_swarm_inputs(task_id, layout)
    }

    pub fn persist_fold_receipt_for_plugin(
        &self,
        task_id: &str,
        receipt: FoldCommitReceipt,
    ) -> Result<(), RetryError> {
        self.persist_fold_receipt(task_id, receipt)
    }

    pub fn prepare_step_context_budget_for_plugin(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        keep: usize,
    ) -> Result<StepBudgetPlan, RetryError> {
        self.prepare_step_context_budget(task_id, snap, layout, request, prompt, keep)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_rotated_checkpoint_and_rebuild_context_for_plugin(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
        endpoint: &ModelEndpointConfig,
        tools: &[ToolDefinition],
        turn_file_changes: &[FileChangeRecord],
        rot: PendingCheckpointRotation,
        summary_text: &str,
        prompt: Option<&TransientPrompt>,
    ) -> Result<RotationResult, RetryError> {
        self.commit_rotated_checkpoint_and_rebuild_context(
            crate::turn_loop::context::RotatedCheckpointCommitParams {
                task_id,
                snap,
                holder,
                role,
                endpoint,
                tools,
                turn_file_changes,
                rot,
                summary_text,
                prompt,
            },
        )
    }

    pub fn rebuild_context_after_checkpoint_branch_for_plugin(
        &self,
        task_id: &str,
        holder: &String,
        role: ConsoleAgentRole,
        tools: &[ToolDefinition],
        reset: &PendingContextReset,
    ) -> Result<(Vec<ModelMessage>, TurnLayout), RetryError> {
        self.rebuild_context_after_checkpoint_branch(task_id, holder, role, tools, reset)
    }

    pub fn commit_cli_checkpoint_reset_requeue(
        &self,
        task_id: &str,
        latest_snap: &TaskSnapshot,
        reset: PendingContextReset,
        backend_label: &str,
    ) {
        let continuation = reset.reminder_message.unwrap_or_else(|| {
            format!(
                "已保存存档点 `{}` 并重置 {} 会话上下文，请从该存档点继续执行。",
                reset.target_checkpoint_id, backend_label
            )
        });
        let delivery_id = format!(
            "{}:ckpt_reset:{}:{}",
            task_id, latest_snap.branch_epoch, reset.target_checkpoint_id
        );
        if !latest_snap
            .consumed_delivery_ids
            .iter()
            .any(|ev| ev == &delivery_id)
        {
            match crate::task_lifecycle::task_input_fields(
                &continuation,
                "checkpoint_branch_reset",
                false,
                Some(&delivery_id),
            ) {
                Ok((input_fields, _)) => {
                    if let Err(err) = self.store.append(
                        &self.store.journal_path(task_id),
                        "task.input",
                        input_fields,
                    ) {
                        eprintln!(
                            "[{backend_label}][checkpoint_branch_reset] append task.input failed task={task_id}: {err}"
                        );
                    }
                }
                Err(err) => {
                    eprintln!(
                        "[{backend_label}][checkpoint_branch_reset] task_input_fields failed task={task_id}: {err}"
                    );
                }
            }
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let mut st = self.write_scheduler();
            st.tasks.insert(task_id.to_string(), Arc::new(rebuilt));
            st.pending_requeue.insert(task_id.to_string());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn settle_completed_cli_turn_output(
        self: &Arc<Self>,
        task_id: &str,
        initial_snap: &TaskSnapshot,
        latest_snap: &TaskSnapshot,
        holder: &str,
        response_text: &str,
        process_note: &str,
        turn_file_changes: &[FileChangeRecord],
    ) {
        use ha_operators::fsm::object_coupling_table::{OutputContract, OutputFacts};
        let effect = OutputFacts::from_task(
            latest_snap,
            holder,
            Self::is_shared_main_session_task(latest_snap),
            self.has_inflight_delegations(task_id),
            self.has_pending_timer(task_id),
        )
        .resolve(OutputContract::CompletedRun);
        self.execute_turn_output_for_plugin(
            initial_snap,
            holder,
            effect,
            response_text,
            process_note,
            turn_file_changes,
        );
    }
}

fn parse_qq_approval_reply(text: &str) -> Option<(bool, &str)> {
    let trimmed = text.trim();
    for (prefix, approve) in [
        ("批准", true),
        ("同意", true),
        ("通过", true),
        ("拒绝", false),
        ("不同意", false),
        ("驳回", false),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let id = rest
                .trim()
                .trim_start_matches([' ', '：', ':', '#', '＃'])
                .trim();
            if !id.is_empty() {
                return Some((approve, id));
            }
        }
    }
    None
}

fn outcome_is_ok(reply: &str) -> bool {
    !reply.starts_with("处理审批失败")
}

#[cfg(test)]
mod qq_approval_reply_tests {
    use super::parse_qq_approval_reply;

    #[test]
    fn parses_direct_qq_approval_commands() {
        assert_eq!(parse_qq_approval_reply("批准 task-f813461f"), Some((true, "task-f813461f")));
        assert_eq!(parse_qq_approval_reply("拒绝 #f813461f"), Some((false, "f813461f")));
        assert_eq!(parse_qq_approval_reply("批准"), None);
        assert_eq!(parse_qq_approval_reply("普通聊天内容"), None);
    }
}

#[cfg(test)]
mod execution_backend_narrow_waist_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::fsm::{TurnLoopState, TurnStepCounters};
    use ha_operators::subjects::s5_turn_verification::{
        s5_stream_step_route, StreamStepRouteRequest, StreamStepStage,
        DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
    };
    use ha_types::{StreamStepRoute, TurnStepRef};
    use pipeline_runtime::ontology::CompositeChip;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockThirdBackend {
        cleared: AtomicUsize,
        prepared: AtomicUsize,
    }

    impl ExecutionBackend for MockThirdBackend {
        fn id(&self) -> &'static str {
            "mock_third"
        }

        fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)> {
            let rest = base_url.strip_prefix("mock-third://")?;
            let (mode, query) = rest.split_once('?').unwrap_or((rest, ""));
            let effort = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("effort="))
                .map(str::to_string);
            Some((mode.to_string(), effort))
        }

        fn clear_session(&self, _data_root: &Path, _scope: ExecutionSessionClearScope<'_>) {
            self.cleared.fetch_add(1, Ordering::SeqCst);
        }

        fn prepare_turn<'a>(
            &'a self,
            _rt: &'a KernelRuntime,
            _args: ExecutionContextPrepArgs<'a>,
        ) -> Result<PreparedExecutionRequest, RetryError> {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new("mock-prepared".to_string()))
        }

        fn stream_step<'a>(
            &'a self,
            _rt: &'a Arc<KernelRuntime>,
            _args: ExecutionStreamStepArgs<'a>,
        ) -> PluginFuture<'a, ControlFlow<(), RetryError>> {
            Box::pin(async { ControlFlow::Break(()) })
        }
    }

    #[tokio::test]
    async fn third_mock_backend_resolves_and_routes_without_core_changes() {
        let dir = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "exec-backend-mock-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let mock = Arc::new(MockThirdBackend {
            cleared: AtomicUsize::new(0),
            prepared: AtomicUsize::new(0),
        });
        rt.register_execution_backend(mock.clone());

        assert_eq!(rt.registered_cli_backend_ids(), vec!["mock_third"]);
        assert!(rt.resolve_execution_backend("https://api.example.com/v1").is_none());

        let resolved = rt
            .resolve_execution_backend("mock-third://fast?effort=low")
            .expect("mock backend should resolve dynamically by endpoint marker");
        assert_eq!(resolved.id, "mock_third");
        assert_eq!(resolved.prompt_mode, "fast");
        assert_eq!(resolved.effort.as_deref(), Some("low"));

        // Default steer/abort/clear_session contract works out of the box.
        assert!(resolved.plugin.steer(&rt, "t-1", "hi").await.is_err());
        assert!(resolved.plugin.abort(&rt, "t-1").await.is_ok());
        rt.clear_all_cli_backend_sessions(ExecutionSessionClearScope::Task("t-1"));
        assert_eq!(mock.cleared.load(Ordering::SeqCst), 1);

        // Route table handles any external backend agnostically (prepare -> run -> failover reset).
        let active_counters = TurnStepCounters {
            phase: TurnLoopState::Preparing,
            ..Default::default()
        };
        let needs_prepare_route = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                    counters: active_counters,
                    stage: StreamStepStage::Entry {
                        has_external_backend: true,
                        backend_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            needs_prepare_route.route,
            StreamStepRoute::ExternalBackend {
                needs_prepare: true
            }
        );

        let ready_route = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                    counters: active_counters,
                    stage: StreamStepStage::Entry {
                        has_external_backend: true,
                        backend_prepared: true,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            ready_route.route,
            StreamStepRoute::ExternalBackend {
                needs_prepare: false
            }
        );

        let http_route = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                    counters: active_counters,
                    stage: StreamStepStage::Entry {
                        has_external_backend: false,
                        backend_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(http_route.route, StreamStepRoute::PrepareAndCompact);

        let failover_post = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                    counters: TurnStepCounters {
                        phase: TurnLoopState::FailingOver,
                        ..Default::default()
                    },
                    stage: StreamStepStage::PostStep {
                        step_ended: false,
                        has_tool_calls: false,
                        rotated_checkpoint: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            failover_post.route,
            StreamStepRoute::RetryBackoffOrRotate {
                reset_codec_session: true,
                reset_backend_request: true,
            }
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
