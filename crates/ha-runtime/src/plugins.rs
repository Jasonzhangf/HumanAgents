//! Pluggable runtime extension host contracts for external CLI inference backends (`agy`, `pi`),
//! peripheral edge gateways (`qqbot`), hot-load overrides (`hot_override`), and scheduled patrol
//! jobs (`patrol_jobs`).
//!
//! Keeps `ha-runtime` core 100% free of concrete third-party bot/CLI/peripheral implementations and
//! independent of `ha-plugins` at the Cargo dependency level.
use crate::ResolveApprovalInput;

use crate::patrol_jobs::{CreatePatrolJobParams, PatrolTriggerPayload, UpdatePatrolJobParams};
use crate::KernelRuntime;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s5_turn_context_plan::{FoldCommitReceipt, PreloadedSwarmInputEntry};
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, ImageAttachment, KernelError, ModelEndpointConfig,
    ModelMessage, ModelRequest, ModelUsage, PatrolJob, SandboxMode, TaskSnapshot, ToolCall,
    ToolDefinition, ToolResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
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

pub use ha_types::QqbotOutboundSenderMeta;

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
    pub quoted_agent_key: Option<String>,
    #[serde(default)]
    pub quoted_project_id: Option<String>,
    #[serde(default)]
    pub quoted_task_id: Option<String>,
    #[serde(default)]
    pub quoted_text: Option<String>,
}

pub fn load_qqbot_image_attachments(attachments: &[QqbotInboundAttachment]) -> Vec<ImageAttachment> {
    let mut local_images: Vec<ImageAttachment> = Vec::new();
    for att in attachments {
        if !att.path.is_empty()
            && att.content_type.to_lowercase().starts_with("image/")
            && att.size <= 4 * 1024 * 1024
        {
            if let Ok(bytes) = std::fs::read(&att.path) {
                let b64 = ha_types::base64_encode(&bytes);
                let mime = att
                    .content_type
                    .split(';')
                    .next()
                    .unwrap_or("image/jpeg")
                    .trim()
                    .to_string();
                local_images.push(ImageAttachment {
                    id: Some(format!("qq-img-{}", local_images.len() + 1)),
                    name: Some(att.filename.clone()),
                    mime_type: mime.clone(),
                    data_url: format!("data:{mime};base64,{b64}"),
                    local_path: None,
                    size_bytes: Some(bytes.len() as u64),
                });
            }
        }
    }
    local_images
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

    fn send_with_meta<'a>(
        &'a self,
        rt: &'a KernelRuntime,
        text: Option<&'a str>,
        image_path: Option<&'a str>,
        file_path: Option<&'a str>,
        file_name: Option<&'a str>,
        _sender_meta: Option<&'a QqbotOutboundSenderMeta>,
    ) -> PluginFuture<'a, Result<Value, String>> {
        self.send(rt, text, image_path, file_path, file_name)
    }

    fn receive_inbound<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        payload: QqbotInboundPayload,
    ) -> PluginFuture<'a, Result<Value, KernelError>>;
}

/// Bundled telemetry payload for `HotOverridePlugin::record_tool_telemetry_if_observed`.
pub struct ToolTelemetryRecord<'a> {
    pub tool_name: &'a str,
    pub source: &'a str,
    pub task_id: Option<&'a str>,
    pub role: Option<&'a str>,
    pub ok: bool,
    pub latency_ms: u64,
    pub error: Option<&'a str>,
}

/// Bundled workspace tool event for `HotOverridePlugin::observe_workspace_tool_for_skill_telemetry`.
pub struct WorkspaceSkillTelemetryEvent<'a> {
    pub call: &'a ToolCall,
    pub ok: bool,
    pub latency_ms: u64,
    pub output: &'a str,
    pub task_id: &'a str,
    pub role: &'a str,
}

/// Bundled query parameters for `HotOverridePlugin::query_override_telemetry_json`.
pub struct HotOverrideTelemetryQuery<'a> {
    pub action: &'a str,
    pub kind: Option<ha_operators::fsm::HotOverrideKind>,
    pub id: Option<&'a str>,
    pub since_hours: u64,
    pub only_failures: bool,
    pub limit: usize,
}

/// Pluggable hot-load override engine (`skill | prompt | tool`) with dry-run shadow workers
/// and telemetry aggregation (`"hot_override"`).
pub trait HotOverridePlugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn apply_hot_prompt_override_for_task(
        &self,
        rt: &KernelRuntime,
        task_id: Option<&str>,
        role_id: &str,
        base_prompt: String,
    ) -> (String, String);

    fn try_execute_hot_tool_override(
        &self,
        rt: &KernelRuntime,
        tool_name: &str,
        args: &Value,
        task_id: &str,
        role: &str,
        workspace_cwd: Option<&str>,
    ) -> Option<Result<String, String>>;

    fn record_tool_telemetry_if_observed(
        &self,
        rt: &KernelRuntime,
        record: ToolTelemetryRecord<'_>,
    );

    fn observe_workspace_tool_for_skill_telemetry(
        &self,
        rt: &KernelRuntime,
        event: WorkspaceSkillTelemetryEvent<'_>,
    );

    fn hot_override_status_json(&self, rt: &KernelRuntime) -> Value;

    fn dry_run_report_json(
        &self,
        rt: &KernelRuntime,
        shadow_task_id: &str,
    ) -> Result<Value, String>;

    fn query_override_telemetry_json(
        &self,
        rt: &KernelRuntime,
        query: HotOverrideTelemetryQuery<'_>,
    ) -> Result<Value, String>;

    fn manage_hot_override_json_with_caller(
        &self,
        rt: &Arc<KernelRuntime>,
        target_id: &str,
        body: &Value,
        caller_task_id: Option<&str>,
    ) -> Result<Value, String>;
}

/// Pluggable patrol job manager, script runner, and periodic sweep scheduler (`"patrol_jobs"`).
pub trait PatrolPlugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn patrol_playbook_path(&self, rt: &KernelRuntime, project_id: &str, job_id: &str) -> PathBuf;

    fn read_patrol_playbook(
        &self,
        rt: &KernelRuntime,
        project_id: &str,
        job_id: &str,
    ) -> Option<String>;

    fn write_patrol_playbook(
        &self,
        rt: &KernelRuntime,
        project_id: &str,
        job_id: &str,
        content: &str,
    ) -> Result<PathBuf, KernelError>;

    fn list_patrol_jobs(&self, rt: &KernelRuntime, project_id: Option<&str>) -> Vec<PatrolJob>;

    fn get_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Option<PatrolJob>;

    fn create_patrol_job(
        &self,
        rt: &KernelRuntime,
        params: CreatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError>;

    fn update_patrol_job(
        &self,
        rt: &KernelRuntime,
        id: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError>;

    fn reclassify_patrol_job(
        &self,
        rt: &Arc<KernelRuntime>,
        id: &str,
        mode: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<Value, KernelError>;

    fn delete_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Result<bool, KernelError>;

    fn run_builtin_host_cluster_health_probe(&self, rt: &KernelRuntime) -> (i32, String, String);

    fn trigger_patrol_job_async<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        id: &'a str,
        manual: bool,
    ) -> PluginFuture<'a, Result<Value, KernelError>>;

    fn trigger_patrol_job_with_payload(
        &self,
        rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError>;

    fn on_patrol_task_turn_finalized(&self, rt: &KernelRuntime, snap: &TaskSnapshot) -> bool;

    fn project_patrol_jobs_for_overview(
        &self,
        rt: &KernelRuntime,
        project_id: Option<&str>,
    ) -> Vec<Value>;

    fn receive_project_patrol_event(
        &self,
        rt: &Arc<KernelRuntime>,
        project_id: &str,
        job_id: Option<&str>,
        payload: PatrolTriggerPayload,
    ) -> Result<Value, KernelError>;

    fn enqueue_legacy_project_patrol_triage_for_ceo(&self, rt: &Arc<KernelRuntime>) -> usize;

    fn restore_and_spawn_patrol_jobs(&self, rt: &Arc<KernelRuntime>);
}

#[derive(Default)]
pub struct RuntimePluginRegistry {
    cli_backends: RwLock<BTreeMap<&'static str, Arc<dyn ExecutionBackend>>>,
    edge_gateways: RwLock<BTreeMap<&'static str, Arc<dyn EdgeGatewayPlugin>>>,
    hot_override: RwLock<Option<Arc<dyn HotOverridePlugin>>>,
    patrol_jobs: RwLock<Option<Arc<dyn PatrolPlugin>>>,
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
    ctx: &ha_operators::tool_ops::ToolContext<'_>,
    call: &ToolCall,
) -> (ToolResult, Option<(ImageAttachment, String)>) {
    crate::turn_loop::tool_exec::exec_read_image_tool_in_sandbox(
        ctx,
        call,
        ha_types::ContextTunables::default().max_read_image_bytes as u64,
    )
}

/// Inputs for committing a rotated checkpoint from a plugin turn.
pub struct PluginCheckpointRotationInput<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a String,
    pub role: ConsoleAgentRole,
    pub endpoint: &'a ModelEndpointConfig,
    pub tools: &'a [ToolDefinition],
    pub turn_file_changes: &'a [FileChangeRecord],
    pub rot: PendingCheckpointRotation,
    pub summary_text: &'a str,
    pub prompt: Option<&'a TransientPrompt>,
}

/// Inputs for settling a completed external-CLI turn output.
pub struct CliTurnOutputSettlementInput<'a> {
    pub task_id: &'a str,
    pub initial_snap: &'a TaskSnapshot,
    pub latest_snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub response_text: &'a str,
    pub process_note: &'a str,
    pub turn_file_changes: &'a [FileChangeRecord],
}

impl KernelRuntime {
    pub fn register_execution_backend(&self, backend: Arc<dyn ExecutionBackend>) {
        if !self.is_peripheral_plugin_allowed(backend.id()) {
            eprintln!(
                "[power-policy] refused peripheral plugin `{}` in {} mode",
                backend.id(),
                self.power_tier().as_str()
            );
            return;
        }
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
        if !self.is_peripheral_plugin_allowed(plugin.id()) {
            eprintln!(
                "[power-policy] refused peripheral plugin `{}` in {} mode",
                plugin.id(),
                self.power_tier().as_str()
            );
            return;
        }
        self.plugins
            .edge_gateways
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin.id(), plugin);
    }

    pub fn register_hot_override_plugin(&self, plugin: Arc<dyn HotOverridePlugin>) {
        if !self.is_peripheral_plugin_allowed(plugin.id()) {
            eprintln!(
                "[power-policy] refused peripheral plugin `{}` in {} mode",
                plugin.id(),
                self.power_tier().as_str()
            );
            return;
        }
        *self
            .plugins
            .hot_override
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(plugin);
    }

    pub fn hot_override_plugin(&self) -> Option<Arc<dyn HotOverridePlugin>> {
        self.plugins
            .hot_override
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn register_patrol_plugin(&self, plugin: Arc<dyn PatrolPlugin>) {
        if !self.is_peripheral_plugin_allowed(plugin.id()) {
            eprintln!(
                "[power-policy] refused peripheral plugin `{}` in {} mode",
                plugin.id(),
                self.power_tier().as_str()
            );
            return;
        }
        *self
            .plugins
            .patrol_jobs
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(plugin);
    }

    pub fn patrol_plugin(&self) -> Option<Arc<dyn PatrolPlugin>> {
        self.plugins
            .patrol_jobs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

    #[doc(hidden)]
    pub fn clear_all_cli_backend_sessions(&self, scope: CliSessionClearScope<'_>) {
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

    /// Probes a Sidecar plugin slot via `PluginHost` when registered for `project_id`.
    /// Returns `None` if no dynamic slot is active or rehearsal-bound for `plugin_id`.
    pub async fn try_call_plugin_for_project(
        &self,
        project_id: &str,
        plugin_id: &str,
        method: &str,
        params: Value,
        timeout: std::time::Duration,
    ) -> Option<Result<(String, Value), String>> {
        let state = self.plugin_host.registry.load_state().ok()?;
        let route_key = crate::plugin_host::PluginRegistry::route_key(project_id, plugin_id);
        let has_rehearsal = state.rehearsal_routes.contains_key(&route_key);
        let has_active = state
            .plugins
            .get(plugin_id)
            .and_then(|e| e.active_version.as_deref())
            .is_some();
        if !has_rehearsal && !has_active {
            return None;
        }
        Some(
            self.plugin_host
                .call_plugin_for_project(project_id, plugin_id, method, params, timeout)
                .await,
        )
    }

    // --- Thin delegating EdgeGateway ("qqbot") facades ---

    pub async fn qqbot_status(&self) -> Value {
        if let Some(res) = self
            .try_call_plugin_for_project(
                ha_types::DEFAULT_GLOBAL_PROJECT_ID,
                "ha-plugin-qqbot",
                "gateway.status",
                json!({}),
                std::time::Duration::from_secs(5),
            )
            .await
        {
            return match res {
                Ok((ver, mut val)) => {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("pluginLoaded".into(), Value::Bool(true));
                        obj.insert("pluginSource".into(), Value::String(format!("sidecar:{ver}")));
                    }
                    val
                }
                Err(err) => json!({
                    "ok": false,
                    "pluginLoaded": true,
                    "sdkInstalled": false,
                    "hasCredentials": false,
                    "gatewayConnected": false,
                    "error": err,
                }),
            };
        }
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

    pub fn qqbot_sender_meta_for(
        &self,
        agent_key: Option<&str>,
        project_id: Option<&str>,
        task_id: Option<&str>,
    ) -> QqbotOutboundSenderMeta {
        let task_snap = task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| self.read_scheduler().tasks.get(id).cloned());
        let resolved_pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                agent_key
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ha_types::project_id_from_agent_key)
                    .filter(|pid| !pid.is_empty())
                    .map(ToString::to_string)
            })
            .or_else(|| {
                task_snap
                    .as_ref()
                    .and_then(|s| s.project_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            });
        let raw_agent = agent_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| task_snap.as_ref().and_then(|s| s.agent_key.as_deref()));

        let is_ceo = raw_agent.is_some_and(ha_types::is_ceo_agent)
            || resolved_pid.as_deref().is_some_and(ha_types::is_global_project);
        if is_ceo {
            return QqbotOutboundSenderMeta {
                address: Some("ceo".to_string()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                task_id: task_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
            };
        }
        let pid = resolved_pid.unwrap_or_default();
        let ws_reg = self.list_workspaces();
        let ws_match = (!pid.is_empty()).then(|| {
            ws_reg
                .workspaces
                .iter()
                .find(|w| w.projects.iter().any(|p| p.id == pid))
        }).flatten();
        let address = match ws_match {
            Some(w) => {
                if let Some(ref mid) = w.machine_id {
                    Some(format!("{mid}.{}", w.name))
                } else {
                    Some(w.name.clone())
                }
            }
            None => (!pid.is_empty()).then(|| pid.clone()),
        };
        let canonical_agent_key = match raw_agent {
            Some(ak)
                if matches!(
                    ha_types::ConsoleAgentRole::from_agent_key(ak),
                    ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::TechMaster
                ) =>
            {
                Some(ak.to_string())
            }
            _ if !pid.is_empty() => Some(ha_types::agent_key_for_project(
                &pid,
                ha_types::ConsoleAgentRole::Explicit,
            )),
            _ => raw_agent.map(ToString::to_string),
        };
        QqbotOutboundSenderMeta {
            address,
            agent_key: canonical_agent_key,
            project_id: (!pid.is_empty()).then_some(pid),
            task_id: task_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
        }
    }

    pub async fn qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
    ) -> Result<Value, String> {
        self.qqbot_send_with_meta(text, image_path, file_path, file_name, None)
            .await
    }

    pub async fn qqbot_send_with_meta(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
        sender_meta: Option<&QqbotOutboundSenderMeta>,
    ) -> Result<Value, String> {
        let mut params = json!({
            "text": text,
            "imagePath": image_path,
            "filePath": file_path,
            "fileName": file_name,
        });
        if let Some(meta) = sender_meta {
            params["senderMeta"] = serde_json::to_value(meta).unwrap_or(Value::Null);
        }
        if let Some(res) = self
            .try_call_plugin_for_project(
                ha_types::DEFAULT_GLOBAL_PROJECT_ID,
                "ha-plugin-qqbot",
                "gateway.send",
                params,
                std::time::Duration::from_secs(15),
            )
            .await
        {
            return res.map(|(_, val)| val);
        }
        let plugin = self
            .edge_gateway_plugin("qqbot")
            .ok_or_else(|| "edge gateway plugin 'qqbot' is not loaded".to_string())?;
        plugin
            .send_with_meta(self, text, image_path, file_path, file_name, sender_meta)
            .await
    }

    pub async fn qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        use ha_operators::qqbot_op::{
            evaluate_qq_approval_dispatch, extract_qq_task_id_from_text, parse_qq_approval_command,
            parse_qq_leading_bracket_header, parse_qq_slash_command,
            QqApprovalDispatchDisposition,
        };

        let plugin = self.edge_gateway_plugin("qqbot").ok_or_else(|| {
            KernelError::Invalid("edge gateway plugin 'qqbot' is not loaded".into())
        })?;
        if parse_qq_slash_command(&payload.text).is_some() {
            return plugin.receive_inbound(self, payload).await;
        }

        let parsed_cmd = parse_qq_approval_command(&payload.text);
        let explicit_task = parsed_cmd
            .as_ref()
            .and_then(|c| c.explicit_target_id.as_deref())
            .and_then(|id| self.find_pending_human_approval_snapshot(id));

        let (leading_header, _) = parse_qq_leading_bracket_header(&payload.text);
        let quoted_task = if payload.is_quote_reply && explicit_task.is_none() {
            let candidate_tid = payload
                .quoted_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    payload
                        .quoted_text
                        .as_deref()
                        .and_then(extract_qq_task_id_from_text)
                });
            candidate_tid
                .as_deref()
                .and_then(|id| self.find_pending_human_approval_snapshot(id))
                .filter(|snap| match leading_header.as_deref() {
                    None => true,
                    Some(hdr) => {
                        let meta = self.qqbot_sender_meta_for(
                            snap.agent_key.as_deref(),
                            snap.project_id.as_deref(),
                            Some(&snap.task_id),
                        );
                        meta.address
                            .as_deref()
                            .is_some_and(|a| a.eq_ignore_ascii_case(hdr))
                            || snap
                                .project_id
                                .as_deref()
                                .is_some_and(|p| p.eq_ignore_ascii_case(hdr))
                    }
                })
        } else {
            None
        };

        let is_permission_approval = quoted_task.as_ref().is_some_and(|snap| {
            snap.pending_approval
                .as_ref()
                .is_some_and(|a| a.kind == ha_types::ApprovalKind::Permission)
        });
        let verb = parsed_cmd.as_ref().map(|c| c.verb);
        let disposition = evaluate_qq_approval_dispatch(
            explicit_task.is_some(),
            quoted_task.is_some(),
            verb,
            is_permission_approval,
        );

        let target_snap = match disposition {
            QqApprovalDispatchDisposition::NormalRoute => {
                return plugin.receive_inbound(self, payload).await;
            }
            QqApprovalDispatchDisposition::ResolveApproveExplicit
            | QqApprovalDispatchDisposition::ResolveRejectExplicit => explicit_task.unwrap(),
            QqApprovalDispatchDisposition::ResolveApproveQuoted
            | QqApprovalDispatchDisposition::ResolveRejectQuoted
            | QqApprovalDispatchDisposition::ResolveFeedbackQuotedFreeText
            | QqApprovalDispatchDisposition::RequireExplicitPermissionVerb => quoted_task.unwrap(),
        };

        let task_id = target_snap.task_id.clone();
        let meta = self.qqbot_sender_meta_for(
            target_snap.agent_key.as_deref(),
            target_snap.project_id.as_deref(),
            Some(&task_id),
        );
        let sender_header = format!("[{}]", meta.address.as_deref().unwrap_or("CEO"));

        if disposition == QqApprovalDispatchDisposition::RequireExplicitPermissionVerb {
            let reply = format!(
                "{sender_header} 该任务（{task_id}）为权限授权审批，请直接引用回复「批准」或「拒绝」确认。"
            );
            if let Err(err) = self
                .qqbot_send_with_meta(Some(&reply), None, None, None, Some(&meta))
                .await
            {
                eprintln!("[ha-runtime][qqbot] permission prompt reply send failed: {err}");
            }
            return Ok(json!({
                "ok": false,
                "error": "permission_approval_requires_explicit_verb",
                "taskId": task_id,
                "targetAgent": meta.agent_key,
                "senderHeader": sender_header,
                "reply": reply,
            }));
        }

        let is_reject = matches!(
            disposition,
            QqApprovalDispatchDisposition::ResolveRejectExplicit
                | QqApprovalDispatchDisposition::ResolveRejectQuoted
        );
        let decision = if is_reject { "reject" } else { "approve" };
        let is_feedback_free_text =
            disposition == QqApprovalDispatchDisposition::ResolveFeedbackQuotedFreeText;

        let local_images = load_qqbot_image_attachments(&payload.attachments);
        let user_body = payload.text.trim();
        let note_text = if is_reject {
            parsed_cmd
                .as_ref()
                .map(|c| c.note.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("QQ 审批回复：拒绝")
                .to_string()
        } else {
            let mut lines = vec![format!(
                "[QQBot 用户来信 · 等价用户输入通道 · 哪里入哪里出：必须使用 qqbot.send 原路回复，正文第一行必须写 {sender_header}]"
            )];
            if payload.is_quote_reply {
                if let Some(qt) = payload.quoted_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    lines.push(format!("（引用消息：{}）", qt.chars().take(200).collect::<String>()));
                }
            }
            if user_body.is_empty() {
                lines.push("用户已在 QQ 批准，请继续执行".to_string());
            } else {
                lines.push(user_body.to_string());
            }
            for att in payload.attachments.iter().filter(|att| !att.path.is_empty()) {
                lines.push(format!("附件路径：{}", att.path));
            }
            lines.join("\n")
        };

        if let Some(ak) = meta.agent_key.as_deref() {
            if let Err(err) = self.append_chat_with_delivery_id(
                "user",
                if user_body.is_empty() {
                    if is_reject { "拒绝" } else { "批准" }
                } else {
                    user_body
                },
                Some(ak),
                Some(&task_id),
                &local_images,
                payload.batch_id.as_deref(),
            ) {
                eprintln!("[ha-runtime][qqbot] append_chat for approval reply failed: {err}");
            }
        }

        let outcome = self
            .resolve_task_approval_with_images_and_delivery_id(ResolveApprovalInput {
                task_id: &task_id,
                decision: decision,
                actor: "human",
                note: Some(&note_text),
                images: local_images,
                channel: ha_types::ApprovalChannel::Human,
                delivery_event_id: payload.batch_id.as_deref(),
                grant_write_scope: Vec::new(),
                remember_for_project: false,
            })
            .await;
        let ok = outcome.is_ok();
        let reply = match outcome {
            Ok(res) => format!(
                "{sender_header} 已{}：{}（{task_id}）",
                if is_reject { "拒绝" } else { "批准" },
                res.task.snapshot.title
            ),
            Err(err) => format!("{sender_header} 处理审批失败（{task_id}）：{err}"),
        };
        if !is_feedback_free_text || !ok {
            if let Err(err) = self
                .qqbot_send_with_meta(Some(&reply), None, None, None, Some(&meta))
                .await
            {
                eprintln!("[ha-runtime][qqbot] approval reply send failed: {err}");
            }
        }
        self.broadcast_update(
            "qqbot.approval_reply",
            json!({
                "taskId": task_id,
                "targetAgent": meta.agent_key,
                "senderHeader": sender_header,
                "decision": decision,
                "ok": ok,
                "batchId": payload.batch_id,
            }),
        );
        Ok(json!({
            "ok": ok,
            "approvalReply": true,
            "taskId": task_id,
            "targetAgent": meta.agent_key,
            "senderHeader": sender_header,
            "decision": decision,
            "reply": reply,
        }))
    }

    fn find_pending_human_approval_snapshot(&self, requested: &str) -> Option<TaskSnapshot> {
        let requested = requested.trim().trim_start_matches(['#', '＃']).trim();
        if requested.is_empty() {
            return None;
        }
        let st = self.read_scheduler();
        let short = requested.strip_prefix("task-").unwrap_or(requested);
        st.tasks.values().find_map(|snap| {
            let eff = Self::effective_task_status_in_state(&st, snap);
            let mut cloned = snap.as_ref().clone();
            cloned.status = eff;
            if !Self::is_human_approval_required(&cloned) {
                return None;
            }
            let ap = cloned.pending_approval.as_ref()?;
            let short_id = cloned.task_id.strip_prefix("task-").unwrap_or(&cloned.task_id);
            let matched = cloned.task_id == requested
                || short_id == short
                || ap.approval_id == requested
                || ap.approval_id.trim_start_matches("appr-") == short;
            matched.then_some(cloned)
        })
    }

    // --- Narrow host bridges for ha-plugins ---

    pub fn now_epoch_ms_for_plugin() -> u64 {
        crate::cluster::now_epoch_ms()
    }

    pub fn format_version_id_for_plugin(seq: u64) -> String {
        crate::runtime_helpers::format_version_id(seq)
    }

    pub fn truncate_tail_for_plugin(bytes: &[u8], max_bytes: usize) -> String {
        crate::runtime_helpers::truncate_tail(bytes, max_bytes)
    }

    pub fn lock_hot_override(&self) -> std::sync::MutexGuard<'_, ()> {
        self.hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn with_hot_override_lock<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = self
            .hot_override_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        f()
    }

    pub fn enqueue_without_drain_for_plugin(&self, task_id: &str) -> Result<bool, KernelError> {
        self.enqueue_without_drain(task_id)
    }

    pub fn drain_queue_for_plugin(self: &Arc<Self>) {
        self.drain_queue();
    }

    pub fn resolve_shadow_worker_context(
        &self,
        caller_task_id: Option<&str>,
        workspace_cwd: Option<String>,
    ) -> (Option<String>, String, String, String) {
        let clean_caller_tid = caller_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let caller_snap = clean_caller_tid.and_then(|cid| {
            self.read_scheduler()
                .tasks
                .get(cid)
                .cloned()
                .or_else(|| self.store.rebuild_task_snapshot(cid).map(Arc::new))
        });
        let inherited_cwd = workspace_cwd
            .or_else(|| caller_snap.as_ref().and_then(|s| s.workspace_cwd.clone()));
        let project_id = {
            let ws_st = self.read_workspaces();
            let sched = self.read_scheduler();
            if let Some(ref csnap) = caller_snap {
                let mut probe = csnap.as_ref().clone();
                if inherited_cwd.is_some() {
                    probe.workspace_cwd = inherited_cwd.clone();
                }
                Self::resolve_task_owning_project_in_state(&ws_st, &sched, &probe, None)
            } else {
                Self::match_workspace_cwd_project_id_in_state(&ws_st, inherited_cwd.as_deref())
                    .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string())
            }
        };
        let caller_agent_key = caller_snap
            .as_ref()
            .and_then(|s| s.agent_key.as_deref().or(s.current_owner.as_deref()))
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if ha_types::is_global_project(&project_id) {
                    ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    ha_types::default_explicit_agent_for_project(&project_id)
                }
            });
        let shadow_agent_key =
            ha_types::agent_key_for_project(&project_id, ha_types::ConsoleAgentRole::Implicit);
        (inherited_cwd, project_id, caller_agent_key, shadow_agent_key)
    }

    pub fn with_patrol_jobs<R>(&self, f: impl FnOnce(&HashMap<String, PatrolJob>) -> R) -> R {
        let st = self.read_patrol();
        f(&st.patrol_jobs)
    }

    pub fn with_patrol_jobs_mut<R>(&self, f: impl FnOnce(&mut HashMap<String, PatrolJob>) -> R) -> R {
        let mut st = self.write_patrol();
        f(&mut st.patrol_jobs)
    }

    pub fn snapshot_system_metrics_for_patrol(
        &self,
    ) -> (
        usize,
        usize,
        Option<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    ) {
        let cached_metrics = self.read_config().latest_system_metrics.clone();
        let sched = self.read_scheduler();
        (sched.active.len(), sched.queue.len(), cached_metrics)
    }

    pub fn snapshot_cluster_peers_for_patrol(&self) -> (String, usize, Vec<String>) {
        let (local_id, total, offline, _, _) = self.snapshot_cluster_health_for_patrol();
        (local_id, total, offline)
    }

    /// Returns `(local_node_id, total_peers, offline_peers, overloaded_peer_alerts, disconnected_from_active_ceo)`
    /// across all cluster machines so `builtin:host-cluster-health` detects remote total-capacity CPU
    /// usage > 90% / RAM/Disk >= 92% and disconnected follower overload without extra network round-trips.
    pub fn snapshot_cluster_health_for_patrol(
        &self,
    ) -> (String, usize, Vec<String>, Vec<String>, bool) {
        let cluster = self.read_cluster();
        let mut offline = Vec::new();
        let mut overloaded = Vec::new();
        for p in cluster.peers.values() {
            let is_draining = cluster
                .node_overrides
                .get(&p.node_id)
                .is_some_and(|ov| ov.draining);
            if !p.online {
                offline.push(p.node_id.clone());
                continue;
            }
            if let Some(ref m) = p.system_metrics {
                let mut reasons = Vec::new();
                if m.cpu_usage_pct > crate::system_metrics::TOTAL_CAPACITY_CPU_THROTTLE_LIMIT_PCT {
                    reasons.push(format!(
                        "CPU {:.1}% of {} cores",
                        m.cpu_usage_pct,
                        m.cpu_cores.max(1)
                    ));
                }
                if m.memory_used_pct >= 92.0 {
                    reasons.push(format!("RAM {:.1}%", m.memory_used_pct));
                }
                if m.disk.used_pct >= 92.0 {
                    reasons.push(format!("Disk {:.1}%", m.disk.used_pct));
                }
                if !reasons.is_empty() {
                    let drain_note = if is_draining { " [draining]" } else { "" };
                    overloaded.push(format!(
                        "{}{} ({})",
                        p.node_id,
                        drain_note,
                        reasons.join(", ")
                    ));
                }
            }
        }
        let disconnected_from_active_ceo = cluster
            .active_ceo_node_id
            .as_deref()
            .filter(|id| !id.is_empty() && *id != cluster.local_node_id)
            .is_some_and(|ceo_nid| {
                cluster
                    .peers
                    .get(ceo_nid)
                    .is_none_or(|peer| !peer.online)
            });
        (
            cluster.local_node_id.clone(),
            cluster.peers.len(),
            offline,
            overloaded,
            disconnected_from_active_ceo,
        )
    }

    /// Purges expired internal runtime temporary spills under `data_root/.ha-tmp` and `data_root/tmp`
    /// older than `min_age_secs` (clamped >= 60s). Never touches user source workspaces or git worktrees.
    pub fn cleanup_expired_runtime_temp_spills(&self, min_age_secs: u64) -> (usize, u64) {
        ha_store::cleanup_expired_runtime_temp_spills(&self.config.data_root, min_age_secs)
    }

    /// Executes reversible local self-protection when a follower machine suffers >= 92% resource pressure
    /// while temporarily disconnected from the remote `active_ceo` node: enables `low_power` concurrency
    /// throttling and purges expired internal `.ha-tmp` spills (>= 600s).
    pub fn apply_disconnected_local_self_protection(&self, reason: &str) -> serde_json::Value {
        let (removed_files, freed_bytes) = self.cleanup_expired_runtime_temp_spills(600);
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let mem_mb = crate::detect_host_memory_mb();
        let allow_auto_low_power =
            ha_operators::system_metrics_op::resolve_host_hardware_class_policy(
                ha_operators::system_metrics_op::classify_host_hardware_class(cores, mem_mb),
            )
            .allow_auto_low_power;
        let active_tier = if allow_auto_low_power {
            let tier = ha_operators::system_metrics_op::PowerTier::LowPower;
            let next_pm = {
                let mut cur = self.read_config().power_mode.clone();
                cur.enabled = true;
                cur.tier = Some(tier);
                cur.sanitized()
            };
            let pm_path = self.config.data_root.join("power-mode.json");
            if let Ok(body) = serde_json::to_string_pretty(&next_pm) {
                if let Err(err) = ha_store::write_file_atomic(&pm_path, &body) {
                    eprintln!("[ha-runtime][self_protection] persist power-mode.json failed: {err}");
                }
            }
            {
                let mut st = self.write_config();
                st.power_mode = next_pm;
            }
            tier.as_str()
        } else {
            self.power_tier().as_str()
        };
        let receipt = serde_json::json!({
            "selfProtected": true,
            "powerTier": active_tier,
            "throttlingApplied": allow_auto_low_power,
            "removedTempFiles": removed_files,
            "freedTempBytes": freed_bytes,
            "reason": reason,
        });
        self.broadcast_update("cluster.local_self_protection", receipt.clone());
        receipt
    }

    /// Formats the KV-cache-safe dynamic tail `<global-ceo-situation-digest>` for `global:ceo` turns,
    /// aggregating CEO portfolio tasks, per-workspace `:explicit` status, and single/multi-machine resource watermarks.
    pub fn format_global_ceo_situation_digest(
        &self,
        current_task_id: &str,
        snap: &ha_types::TaskSnapshot,
    ) -> String {
        let (_, _, portfolio_items) =
            ha_operators::goal_patch_op::fold_portfolio_goals(&snap.goal_patches, None);
        let portfolio_line = if portfolio_items.is_empty() {
            "none (新多目标请求可通过 task.op(action=\"update_goal\", goalId=\"goal:A\", ...) 挂载动态浮标)".to_string()
        } else {
            portfolio_items
                .iter()
                .map(|it| {
                    if it.linked_task_ids.is_empty() {
                        format!("{}[{}]: {}", it.goal_id, it.status, it.primary_text)
                    } else {
                        format!(
                            "{}[{};linked={}]: {}",
                            it.goal_id,
                            it.status,
                            it.linked_task_ids.join(","),
                            it.primary_text
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ")
        };

        let projects = self.list_workspace_projects_for_patrol();
        let paused_set: std::collections::BTreeSet<String> = self
            .read_scheduler()
            .inference_pause
            .paused_projects
            .keys()
            .cloned()
            .collect();
        let open_tickets_by_proj = {
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for tk in self.list_structured_tickets(None) {
                if !tk.status.is_terminal() {
                    *counts.entry(tk.project_id.clone()).or_insert(0) += 1;
                }
            }
            counts
        };
        let ws_lines: Vec<String> = {
            let sched = self.read_scheduler();
            projects
                .into_iter()
                .filter(|(pid, _, _)| !ha_types::is_global_project(pid))
                .take(16)
                .map(|(pid, pname, _)| {
                    let mut live = 0usize;
                    let mut waiting = 0usize;
                    let mut failed = 0usize;
                    for t in sched.tasks.values() {
                        if t.archived
                            || t.task_id == current_task_id
                            || t.project_id.as_deref() != Some(pid.as_str())
                        {
                            continue;
                        }
                        match t.status {
                            ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued => {
                                live += 1;
                            }
                            ha_types::TaskStatus::Waiting | ha_types::TaskStatus::Blocked => {
                                waiting += 1;
                            }
                            ha_types::TaskStatus::Failed
                                if t.stage != Some(ha_types::TaskStage::Closed) =>
                            {
                                failed += 1;
                            }
                            _ => {}
                        }
                    }
                    let paused_flag = if paused_set.contains(&pid) {
                        ", PAUSED"
                    } else {
                        ""
                    };
                    let open_tk = open_tickets_by_proj.get(&pid).copied().unwrap_or(0);
                    format!(
                        "  - {pname} (`{pid}` -> `{pid}:explicit`{paused_flag}): live={live}, waiting={waiting}, failed={failed}, openTickets={open_tk}"
                    )
                })
                .collect()
        };

        let local_metrics = self.latest_system_metrics();
        let power_tier = self.read_config().power_mode.effective_tier();
        let cluster = self.read_cluster();
        let local_line = match local_metrics {
            Some(m) => format!(
                "  - local `{}` (power={:?}): CPU {:.1}%, RAM {:.1}%, Disk {:.1}%, active={}, queued={}",
                cluster.local_node_id,
                power_tier,
                m.cpu_usage_pct,
                m.memory_used_pct,
                m.disk.used_pct,
                m.active_tasks,
                m.queued_tasks
            ),
            None => format!(
                "  - local `{}` (power={:?}): metrics warming up",
                cluster.local_node_id, power_tier
            ),
        };
        let mut machine_lines = vec![local_line];
        for p in cluster.peers.values().take(12) {
            let draining = cluster
                .node_overrides
                .get(&p.node_id)
                .is_some_and(|ov| ov.draining);
            let state_tag = match (p.online, draining) {
                (true, false) => "online",
                (true, true) => "online+DRAINING",
                (false, false) => "OFFLINE",
                (false, true) => "OFFLINE+DRAINING",
            };
            let metric_str = match p.system_metrics.as_ref() {
                Some(m) => format!(
                    "CPU {:.1}%, RAM {:.1}%, Disk {:.1}%, live={}, waiting={}",
                    m.cpu_usage_pct, m.memory_used_pct, m.disk.used_pct, p.live_tasks, p.waiting_tasks
                ),
                None => format!("live={}, waiting={}", p.live_tasks, p.waiting_tasks),
            };
            machine_lines.push(format!("  - peer `{}` ({state_tag}): {metric_str}", p.node_id));
        }

        let ws_body = if ws_lines.is_empty() {
            "  - (尚无已注册业务工作区)".to_string()
        } else {
            ws_lines.join("\n")
        };
        format!(
            "<global-ceo-situation-digest>
             - CEO 多目标任务栏: {portfolio_line}
             - 各工作区小 Manager (`<projectId>:explicit`) 实时态势:
{ws_body}
             - 本机与集群机器水位:
{}
             </global-ceo-situation-digest>",
            machine_lines.join("\n")
        )
    }

    pub fn list_workspace_projects_for_patrol(&self) -> Vec<(String, String, Option<String>)> {
        let mut out = Vec::new();
        let ws_st = self.read_workspaces();
        for ws in &ws_st.workspaces.workspaces {
            for p in &ws.projects {
                let cwd = if !p.cwd.trim().is_empty() {
                    Some(p.cwd.clone())
                } else if !ws.cwd.trim().is_empty() {
                    Some(ws.cwd.clone())
                } else {
                    None
                };
                out.push((p.id.clone(), p.name.clone(), cwd));
            }
        }
        out
    }

    pub fn patrol_subagent_defaults(&self) -> (Option<String>, Option<String>) {
        let st = self.read_provider();
        let cfg = st.subagent_defaults.get("patrol");
        (
            cfg.and_then(|c| c.provider.clone())
                .filter(|s| !s.trim().is_empty()),
            cfg.and_then(|c| c.model.clone())
                .filter(|s| !s.trim().is_empty()),
        )
    }

    pub fn find_active_patrol_task_id(&self, job: &PatrolJob) -> Option<String> {
        let sched = self.read_scheduler();
        let marker = format!("(id={})", job.id);
        let active_match = job
            .last_task_id
            .as_deref()
            .and_then(|tid| sched.tasks.get(tid))
            .filter(|t| {
                ha_operators::fsm::patrol_fsm_op::is_patrol_task_active_status(
                    t.archived, t.stage, t.status,
                )
            })
            .map(|t| t.task_id.clone());
        if active_match.is_some() {
            return active_match;
        }
        sched
            .tasks
            .values()
            .find(|t| {
                ha_operators::fsm::patrol_fsm_op::is_patrol_task_active_status(
                    t.archived, t.stage, t.status,
                ) && t.agent_key.as_deref() == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                    && t.directive.contains(&marker)
            })
            .map(|t| t.task_id.clone())
    }

    pub fn has_other_active_patrol_task(&self, exclude_task_id: &str, job_id: &str) -> bool {
        let marker = format!("(id={job_id})");
        self.read_scheduler().tasks.values().any(|t| {
            t.task_id != exclude_task_id
                && ha_operators::fsm::patrol_fsm_op::is_patrol_task_active_status(
                    t.archived, t.stage, t.status,
                )
                && t.agent_key.as_deref() == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                && t.directive.contains(&marker)
        })
    }

    pub fn active_task_ids_snapshot(&self) -> HashSet<String> {
        self.read_scheduler().active.clone()
    }

    pub fn is_task_live_running_for_patrol(&self, task_id: &str) -> bool {
        self.read_scheduler().tasks.get(task_id).is_some_and(|t| {
            ha_operators::fsm::patrol_fsm_op::is_patrol_task_live_running(
                t.archived, t.stage, t.status,
            )
        })
    }

    pub fn mark_patrol_jobs_started_once(&self) -> bool {
        if self.skip_recovery {
            return false;
        }
        !self
            .patrol_jobs_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
    }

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

    pub fn commit_rotated_checkpoint_and_rebuild_context_for_plugin(
        &self,
        input: PluginCheckpointRotationInput<'_>,
    ) -> Result<RotationResult, RetryError> {
        let PluginCheckpointRotationInput {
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
        } = input;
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
                atomic_save: None,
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

    pub fn settle_completed_cli_turn_output(
        self: &Arc<Self>,
        input: CliTurnOutputSettlementInput<'_>,
    ) {
        let CliTurnOutputSettlementInput {
            task_id,
            initial_snap,
            latest_snap,
            holder,
            response_text,
            process_note,
            turn_file_changes,
        } = input;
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
