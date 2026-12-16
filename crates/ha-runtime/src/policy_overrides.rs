//! S1 Governance runtime policy overrides and safety-guard management.

use super::*;

impl KernelRuntime {
    pub fn get_safety_guard(&self) -> ha_types::SafetyGuardConfig {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .safety_guard
            .clone()
    }

    pub fn set_safety_guard(
        &self,
        cfg: ha_types::SafetyGuardConfig,
    ) -> Result<ha_types::SafetyGuardConfig, KernelError> {
        ha_operators::tool_ops::validate_safety_guard_config(&cfg)
            .map_err(KernelError::Invalid)?;
        ha_store::write_json_document(&self.config.data_root.join("safety-guard.json"), &cfg)
            .map_err(KernelError::Io)?;
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .safety_guard = cfg.clone();
        self.broadcast_update("safety_guard.updated", json!({ "enabled": cfg.enabled }));
        Ok(cfg)
    }

    pub fn get_runtime_policy_overrides(&self) -> ha_operators::fsm::RuntimePolicyTableOverride {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .policy_overrides
            .clone()
    }

    fn policy_audit_log_path(&self) -> std::path::PathBuf {
        self.config
            .data_root
            .join("memory-audit")
            .join("policy-mutations.jsonl")
    }

    fn record_policy_mutation_audit(
        &self,
        scope: &str,
        project_id: Option<&str>,
        actor: &str,
        action: &str,
        before: &Value,
        after: &Value,
    ) {
        let mut data = BTreeMap::new();
        data.insert("scope".into(), Value::String(scope.to_string()));
        if let Some(pid) = project_id {
            data.insert("projectId".into(), Value::String(pid.to_string()));
        }
        data.insert("actor".into(), Value::String(actor.to_string()));
        data.insert("action".into(), Value::String(action.to_string()));
        data.insert("ephemeralUntilRestart".into(), Value::Bool(true));
        data.insert("before".into(), before.clone());
        data.insert("after".into(), after.clone());
        if let Err(err) = self
            .store
            .append(&self.policy_audit_log_path(), "policy.runtime_override", data)
        {
            eprintln!(
                "[ha-runtime][policy] failed to append policy.runtime_override ({scope}/{actor}): {err}"
            );
        }

        let target_project = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let memory_agent_key =
            ha_types::agent_key_for_project(target_project, ha_types::ConsoleAgentRole::Memory);
        if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: memory_agent_key.clone(),
            project_id: Some(target_project.to_string()),
            category: ha_types::InboxCategory::Memory,
            priority: ha_types::InboxPriority::P2,
            title: format!("[运行时权限覆写审计] {actor} 动态调整 {scope} 策略表（重启恢复基线）"),
            summary: format!(
                "actor={actor} action={action} scope={scope} projectId={target_project}；本次覆写仅在当前进程内存生效，重启自动恢复基线。请记忆 Agent 复盘变更原因与实际后果。"
            ),
            source: "framework-policy-audit".into(),
            dedupe_key: Some(format!("policy_audit:{scope}:{target_project}")),
            ref_task_id: None,
            ref_ticket_id: None,
        }) {
            eprintln!(
                "[ha-runtime][policy] failed to enqueue policy override audit inbox for {memory_agent_key} ({scope}): {err}"
            );
        }
    }

    pub fn list_policy_mutation_audits(&self, limit: usize) -> Vec<Value> {
        let path = self.policy_audit_log_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let mut items: Vec<Value> = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect();
        if items.len() > limit {
            items = items.split_off(items.len() - limit);
        }
        items
    }

    pub fn set_runtime_policy_overrides(
        &self,
        mut ov: ha_operators::fsm::RuntimePolicyTableOverride,
        actor: Option<&str>,
    ) -> Result<ha_operators::fsm::RuntimePolicyTableOverride, KernelError> {
        ha_operators::fsm::validate_runtime_policy_override(&ov)
            .map_err(KernelError::Invalid)?;
        let actor_str = actor
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("runtime_api");
        ov.updated_at = Some(chrono::Utc::now().to_rfc3339());
        ov.updated_by = Some(actor_str.to_string());
        let before = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let prev = st.policy_overrides.clone();
            st.policy_overrides = ov.clone();
            prev
        };
        self.record_policy_mutation_audit(
            "global",
            None,
            actor_str,
            "update_policy",
            &json!(before),
            &json!(ov),
        );
        self.broadcast_update(
            "policy_table.updated",
            json!({
                "ephemeralUntilRestart": true,
                "roleSandboxOverrides": ov.role_sandbox_unrestricted.len(),
                "writeScopeOverrides": ov.role_write_scope_extends_sandbox.len(),
                "approvalRouteOverrides": ov.approval_route_overrides.len(),
                "projectOverrides": ov.project_overrides.len(),
            }),
        );
        Ok(ov)
    }

    pub fn set_project_policy_override(
        &self,
        project_id: &str,
        mut pov: ha_operators::fsm::ProjectPolicyOverride,
        actor: Option<&str>,
    ) -> Result<ha_operators::fsm::RuntimePolicyTableOverride, KernelError> {
        let pid = project_id.trim();
        ha_operators::fsm::validate_project_policy_override(pid, &pov)
            .map_err(KernelError::Invalid)?;
        let actor_str = actor
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("runtime_project_api");
        pov.updated_at = Some(chrono::Utc::now().to_rfc3339());
        pov.updated_by = Some(actor_str.to_string());
        let (before_proj, saved) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let prev = st.policy_overrides.project_overrides.get(pid).cloned();
            st.policy_overrides
                .project_overrides
                .insert(pid.to_string(), pov.clone());
            st.policy_overrides.updated_at = pov.updated_at.clone();
            st.policy_overrides.updated_by = Some(actor_str.to_string());
            (prev, st.policy_overrides.clone())
        };
        self.record_policy_mutation_audit(
            "project",
            Some(pid),
            actor_str,
            "update_project_policy",
            &json!(before_proj),
            &json!(pov),
        );
        self.broadcast_update(
            "policy_table.updated",
            json!({
                "ephemeralUntilRestart": true,
                "scope": "project",
                "projectId": pid,
                "projectOverrides": saved.project_overrides.len(),
            }),
        );
        Ok(saved)
    }

    pub fn reset_runtime_policy_overrides(
        &self,
        actor: Option<&str>,
    ) -> ha_operators::fsm::RuntimePolicyTableOverride {
        let actor_str = actor
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("runtime_api");
        let empty = ha_operators::fsm::RuntimePolicyTableOverride::default();
        let before = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let prev = st.policy_overrides.clone();
            st.policy_overrides = empty.clone();
            prev
        };
        self.record_policy_mutation_audit(
            "global",
            None,
            actor_str,
            "reset_to_baseline",
            &json!(before),
            &json!(empty),
        );
        self.broadcast_update(
            "policy_table.reset",
            json!({ "ephemeralUntilRestart": true, "resetBy": actor_str }),
        );
        empty
    }
}
