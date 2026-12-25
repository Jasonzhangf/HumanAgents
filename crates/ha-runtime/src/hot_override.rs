//! Thin delegating facade for Unified Hot-Load Overrides (`skill | prompt | tool`).
//! Concrete implementation lives in `ha_plugins::hot_override` (`DefaultHotOverridePlugin`),
//! mounted onto `KernelRuntime` via `ha_plugins::install_default_plugins`.

use crate::KernelRuntime;
use ha_types::ToolCall;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

impl KernelRuntime {
    pub fn hot_overrides_root(&self) -> PathBuf {
        self.storage_layout().hot_overrides_dir()
    }

    pub fn record_tool_telemetry_if_observed(
        &self,
        tool_name: &str,
        source: &str,
        task_id: Option<&str>,
        role: Option<&str>,
        ok: bool,
        latency_ms: u64,
        error: Option<&str>,
    ) {
        if let Some(plugin) = self.hot_override_plugin() {
            plugin.record_tool_telemetry_if_observed(
                self,
                crate::plugins::ToolTelemetryRecord {
                    tool_name,
                    source,
                    task_id,
                    role,
                    ok,
                    latency_ms,
                    error,
                },
            );
        }
    }

    pub fn observe_workspace_tool_for_skill_telemetry(
        &self,
        call: &ToolCall,
        ok: bool,
        latency_ms: u64,
        output: &str,
        task_id: &str,
        role: &str,
    ) {
        if let Some(plugin) = self.hot_override_plugin() {
            plugin.observe_workspace_tool_for_skill_telemetry(
                self,
                crate::plugins::WorkspaceSkillTelemetryEvent {
                    call,
                    ok,
                    latency_ms,
                    output,
                    task_id,
                    role,
                },
            );
        }
    }

    pub fn apply_hot_prompt_override_for_task(
        &self,
        task_id: Option<&str>,
        role_id: &str,
        base_prompt: String,
    ) -> (String, String) {
        match self.hot_override_plugin() {
            Some(plugin) => {
                plugin.apply_hot_prompt_override_for_task(self, task_id, role_id, base_prompt)
            }
            None => (base_prompt, "builtin".to_string()),
        }
    }

    pub fn try_execute_hot_tool_override(
        &self,
        tool_name: &str,
        args: &Value,
        task_id: &str,
        role: &str,
        workspace_cwd: Option<&str>,
    ) -> Option<Result<String, String>> {
        self.hot_override_plugin()?.try_execute_hot_tool_override(
            self,
            tool_name,
            args,
            task_id,
            role,
            workspace_cwd,
        )
    }

    pub fn dry_run_report_json(&self, shadow_task_id: &str) -> Result<Value, String> {
        let plugin = self
            .hot_override_plugin()
            .ok_or_else(|| "hot_override plugin is not loaded".to_string())?;
        plugin.dry_run_report_json(self, shadow_task_id)
    }

    pub fn hot_override_status_json(&self) -> Value {
        match self.hot_override_plugin() {
            Some(plugin) => plugin.hot_override_status_json(self),
            None => json!({
                "ok": false,
                "pluginLoaded": false,
                "error": "hot_override plugin is not loaded",
            }),
        }
    }

    pub fn query_override_telemetry_json(
        &self,
        action: &str,
        kind: Option<ha_operators::fsm::HotOverrideKind>,
        id: Option<&str>,
        since_hours: u64,
        only_failures: bool,
        limit: usize,
    ) -> Result<Value, String> {
        let plugin = self
            .hot_override_plugin()
            .ok_or_else(|| "hot_override plugin is not loaded".to_string())?;
        plugin.query_override_telemetry_json(
            self,
            crate::plugins::HotOverrideTelemetryQuery {
                action,
                kind,
                id,
                since_hours,
                only_failures,
                limit,
            },
        )
    }

    pub fn manage_hot_override_json(
        self: &Arc<Self>,
        target_id: &str,
        body: &Value,
    ) -> Result<Value, String> {
        self.manage_hot_override_json_with_caller(target_id, body, None)
    }

    pub fn manage_hot_override_json_with_caller(
        self: &Arc<Self>,
        target_id: &str,
        body: &Value,
        caller_task_id: Option<&str>,
    ) -> Result<Value, String> {
        let plugin = self
            .hot_override_plugin()
            .ok_or_else(|| "hot_override plugin is not loaded".to_string())?;
        plugin.manage_hot_override_json_with_caller(self, target_id, body, caller_task_id)
    }
}
