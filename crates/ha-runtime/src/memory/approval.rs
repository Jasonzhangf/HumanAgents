use super::*;
use crate::CreateTrustLevel;
use ha_operators::memory_lifecycle_op::{
    lookup_memory_persona_role_policy, strip_marked_markdown_block,
    upsert_erp_skill_markdown_section, upsert_marked_markdown_bullet,
};
use ha_operators::subjects::s8_memory_approval_plan::{
    build_completed_memory_review_advice_pure, build_daily_project_memory_audit_plan_pure,
    build_memory_proposal_entry_pure, compose_explicit_persona_and_user_prompt_pure,
    compose_memory_context_prompt_pure, evaluate_memory_audit_trigger_mode,
    fold_erp_friction_signals_pure, plan_complete_memory_independent_review_pure,
    plan_memory_independent_review_pure, plan_revise_pending_memory_pure,
    s8_memory_curation_activation_plan, s8_pending_memory_projection_plan,
    MemoryAuditDispatchDecision, MemoryCurationActivationContext, MemoryCurationActivationPlan,
    MemoryCurationActivationRequest, PendingMemoryProjectionContext, PendingMemoryProjectionMode,
    PendingMemoryProjectionOutput, PendingMemoryProjectionRequest,
    DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

impl KernelRuntime {
    pub fn propose_memory_for_approval(
        &self,
        scope: MemoryTargetScope,
        project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> MemoryEntry {
        self.propose_memory_for_approval_with_skill(
            scope, project_id, task_id, title, content, None,
        )
    }

    pub fn propose_memory_for_approval_with_skill(
        &self,
        scope: MemoryTargetScope,
        project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
        target_skill: Option<&str>,
    ) -> MemoryEntry {
        let (effective_scope, effective_proj) =
            self.resolve_memory_scope_and_project(scope, project_id, task_id, title, content);
        let normalized_skill =
            target_skill.and_then(|raw| Self::sanitize_erp_skill_slug(raw).ok());
        let target_path = match (&effective_scope, normalized_skill.as_ref()) {
            (MemoryTargetScope::ErpSkill, Some(slug)) => {
                self.config.data_root.join("skills").join(slug).join("SKILL.md")
            }
            _ => self.memory_target_file(&effective_scope, Some(&effective_proj)),
        };
        let creator_id = task_id
            .and_then(|tid| self.get_task(tid))
            .and_then(|t| t.snapshot.creator_id);
        let entry = build_memory_proposal_entry_pure(
            format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            effective_scope,
            effective_proj,
            task_id,
            creator_id.as_deref(),
            title,
            content,
            normalized_skill,
            target_path.display().to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if let Ok(Value::Object(map)) = serde_json::to_value(&entry) {
            let m: BTreeMap<String, Value> = map.into_iter().collect();
            if let Err(e) = self.store.append(&pending_path, "memory.pending", m) {
                eprintln!(
                    "[ha-runtime] failed to persist memory.pending {}: {e}",
                    entry.id
                );
            }
        }
        entry
    }

    pub fn run_daily_midnight_consolidation(&self) -> Option<MemoryEntry> {
        self.cleanup_expired_playground_tmp();
        let _ = self.record_periodic_host_resource_summary("midnight_consolidation");
        None
    }

    pub(crate) fn spawn_midnight_memory_consolidator(self: &std::sync::Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let now = chrono::Local::now();
                let next_midnight = (now + chrono::Duration::days(1))
                    .date_naive()
                    .and_hms_opt(0, 0, 5)
                    .and_then(|dt| dt.and_local_timezone(chrono::Local).single());
                let wait_secs = next_midnight
                    .map(|target| (target - now).num_seconds().max(60) as u64)
                    .unwrap_or(86_400);
                tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
                let rt_bg = std::sync::Arc::clone(&rt);
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = rt_bg.run_daily_backup();
                    let _ = rt_bg.run_daily_midnight_consolidation();
                    let _ = rt_bg.run_daily_memory_audit();
                })
                .await;
            }
        });
    }

    pub fn schedule_post_close_background_hooks(
        self: &std::sync::Arc<Self>,
        closed: ha_types::TaskSnapshot,
        outcome: String,
    ) {
        let should_schedule_mem = !closed.is_memory_background()
            && matches!(
                evaluate_memory_audit_trigger_mode(self.memory_audit_trigger_mode(), false),
                Ok(MemoryAuditDispatchDecision::SchedulePerTaskBackground)
            );
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if should_schedule_mem {
                let rt_mem = std::sync::Arc::clone(self);
                let closed_clone = closed;
                let outcome_clone = outcome;
                handle.spawn_blocking(move || {
                    if !rt_mem.config.data_root.exists() {
                        return;
                    }
                    let _ = rt_mem.activate_memory_agent_for_closed_task(&closed_clone, &outcome_clone);
                });
            }
            if self
                .post_close_anomaly_sweep_scheduled
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .is_ok()
            {
                let rt_sweep = std::sync::Arc::clone(self);
                handle.spawn_blocking(move || {
                    rt_sweep
                        .post_close_anomaly_sweep_scheduled
                        .store(false, std::sync::atomic::Ordering::Release);
                    if !rt_sweep.config.data_root.exists() {
                        return;
                    }
                    let _ = rt_sweep.inspect_task_anomalies();
                });
            }
        } else {
            if should_schedule_mem {
                let _ = self.activate_memory_agent_for_closed_task(&closed, &outcome);
            }
            let _ = self.inspect_task_anomalies();
        }
    }

    pub fn run_daily_memory_audit(self: &std::sync::Arc<Self>) -> Vec<String> {
        if !matches!(
            evaluate_memory_audit_trigger_mode(self.memory_audit_trigger_mode(), true),
            Ok(MemoryAuditDispatchDecision::ScheduleDailyProjectWide)
        ) {
            return Vec::new();
        }
        let day_key = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut projects: Vec<(String, String, Option<String>)> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        for ws in self.list_workspaces().workspaces {
            for proj in ws.projects {
                if seen_ids.insert(proj.id.clone()) {
                    let cwd = if proj.cwd.trim().is_empty() {
                        self.find_project_cwd(&proj.id)
                    } else {
                        Some(proj.cwd)
                    };
                    projects.push((proj.id, proj.name, cwd));
                }
            }
        }
        if seen_ids.insert(DEFAULT_GLOBAL_PROJECT_ID.to_string()) {
            projects.push((
                DEFAULT_GLOBAL_PROJECT_ID.to_string(),
                "Global".to_string(),
                self.find_project_cwd(DEFAULT_GLOBAL_PROJECT_ID),
            ));
        }

        let mut created_ids = Vec::new();
        for (proj_id, proj_name, cwd) in projects {
            let memory_agent_key =
                ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);
            let marker = format!("[每日记忆审计:{day_key}]");
            let (skip_busy_or_dup, recent_closed_summaries) = {
                let st = self.read_state();
                let memory_busy = st.tasks.values().any(|t| {
                    !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && t.agent_key.as_deref() == Some(memory_agent_key.as_str())
                        && matches!(
                            Self::effective_task_status_in_state(&st, t),
                            ha_types::TaskStatus::Running
                                | ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Created
                        )
                });
                let already_audited_today = st.tasks.values().any(|t| {
                    !t.archived
                        && t.project_id.as_deref() == Some(proj_id.as_str())
                        && t.title.starts_with(&marker)
                });
                if memory_busy || already_audited_today {
                    (true, Vec::new())
                } else {
                    let mut closed_tasks: Vec<&ha_types::TaskSnapshot> = st
                        .tasks
                        .values()
                        .filter(|t| {
                            !t.archived
                                && !t.is_memory_background()
                                && t.project_id.as_deref() == Some(proj_id.as_str())
                                && t.stage == Some(ha_types::TaskStage::Closed)
                                && t.parent_task_id.is_none()
                        })
                        .collect();
                    closed_tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                    let summaries: Vec<String> = closed_tasks
                        .into_iter()
                        .take(12)
                        .map(|t| format!("- {}: {} ({:?})", t.task_id, t.title, t.status))
                        .collect();
                    (false, summaries)
                }
            };
            if skip_busy_or_dup {
                continue;
            }
            let plan = build_daily_project_memory_audit_plan_pure(
                &proj_id,
                &proj_name,
                &day_key,
                &recent_closed_summaries,
                cwd.as_deref(),
            );
            if let Ok(created) = self.create_task(
                crate::TaskCreateInput {
                    title: plan.task_title,
                    directive: plan.directive,
                    project_id: Some(plan.project_id),
                    parent_task_id: None,
                    dispatch_purpose: Some(plan.dispatch_purpose),
                    initial_owner: Some(plan.memory_agent_key.clone()),
                    agent_key: Some(plan.memory_agent_key),
                    task_category: Some(ha_types::TaskCategory::MemoryAudit),
                    workspace_cwd: plan.workspace_cwd,
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            ) {
                created_ids.push(created.snapshot.task_id);
            }
        }
        created_ids
    }

    /// Collects ERP workflow friction signals via `ERP_FRICTION_JOURNAL_RULE_TABLE`.
    pub(super) fn collect_erp_friction_signals_for_task(&self, root_task_id: &str) -> Vec<String> {
        let mut target_tids = vec![root_task_id.to_string()];
        {
            let st = self.read_state();
            for t in st.tasks.values() {
                if t.parent_task_id.as_deref() == Some(root_task_id) {
                    target_tids.push(t.task_id.clone());
                }
            }
        }
        let journals: Vec<(String, Vec<ha_types::JournalEntry>)> = target_tids
            .into_iter()
            .map(|tid| {
                let entries = self.store.replay(&self.store.journal_path(&tid));
                (tid, entries)
            })
            .collect();
        fold_erp_friction_signals_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            journals
                .iter()
                .map(|(tid, entries)| (tid.as_str(), entries.as_slice())),
        )
    }

    pub fn activate_memory_agent_for_closed_task(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) -> Option<String> {
        let proj_id = closed
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let memory_agent_key =
            ha_types::agent_key_for_project(proj_id, ha_types::ConsoleAgentRole::Memory);
        let resolved_cwd = closed
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(proj_id));
        let user_signals = self.recent_user_conversation_signals_since(
            Some(proj_id),
            8,
            Some(closed.created_at.as_str()),
        );
        let erp_friction_signals = self.collect_erp_friction_signals_for_task(&closed.task_id);

        let plan = {
            let st = self.read_state();
            let memory_busy = st.tasks.values().any(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.agent_key.as_deref() == Some(memory_agent_key.as_str())
                    && matches!(
                        Self::effective_task_status_in_state(&st, t),
                        ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Created
                    )
            });
            let ctx = MemoryCurationActivationContext {
                policy: &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
                closed,
                outcome,
                existing_tasks: &st.tasks,
                resolved_cwd: resolved_cwd.as_deref(),
                user_signals: &user_signals,
                erp_friction_signals: &erp_friction_signals,
            };
            let res = s8_memory_curation_activation_plan().run(
                &ctx,
                MemoryCurationActivationRequest {
                    memory_agent_busy: memory_busy,
                },
            );
            res
        }
        .ok()?;

        match plan {
            MemoryCurationActivationPlan::Skip => None,
            MemoryCurationActivationPlan::EnqueueOnly { inbox } => {
                self.enqueue_memory_audit_inbox(inbox);
                None
            }
            MemoryCurationActivationPlan::EnqueueAndCreateTask {
                inbox,
                task_title,
                directive,
                project_id,
                memory_agent_key,
                dispatch_purpose,
                workspace_cwd,
            } => {
                self.enqueue_memory_audit_inbox(inbox);
                let created = self
                    .create_task(
                        crate::TaskCreateInput {
                            title: task_title,
                            directive,
                            project_id: Some(project_id),
                            parent_task_id: None,
                            dispatch_purpose: Some(dispatch_purpose),
                            initial_owner: Some(memory_agent_key.clone()),
                            agent_key: Some(memory_agent_key),
                            task_category: Some(ha_types::TaskCategory::MemoryAudit),
                            workspace_cwd,
                            ..Default::default()
                        },
                        true,
                        CreateTrustLevel::Internal,
                    )
                    .ok()?;
                Some(created.snapshot.task_id)
            }
        }
    }

    fn enqueue_memory_audit_inbox(
        &self,
        inbox: ha_operators::subjects::s8_memory_approval_plan::MemoryAuditInboxPlan,
    ) {
        let target = inbox.target_agent_key.clone();
        let dedupe_key = inbox.dedupe_key.clone();
        if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: inbox.target_agent_key,
            project_id: Some(inbox.project_id),
            category: ha_types::InboxCategory::Memory,
            priority: ha_types::InboxPriority::P2,
            title: inbox.title,
            summary: inbox.summary,
            source: "framework-memory-auditor".into(),
            dedupe_key: Some(inbox.dedupe_key),
            ref_task_id: Some(inbox.ref_task_id),
            ref_ticket_id: inbox.ref_ticket_id,
        }) {
            eprintln!(
                "[ha-runtime][memory] failed to enqueue memory audit inbox for {target} ({dedupe_key}): {err}"
            );
        }
    }

    pub fn global_memory_index_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("memory.md")
    }

    pub fn soul_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("SOUL.md")
    }

    pub fn user_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("USER.md")
    }

    /// Cache-friendly scoped core memory loader driven by `MEMORY_PERSONA_ROLE_POLICY_TABLE`.
    pub fn build_scoped_core_memory_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
    ) -> String {
        let policy = lookup_memory_persona_role_policy(role);
        let head_limit = DEFAULT_MEMORY_APPROVAL_POLICY_TABLE.core_memory_head_bytes;
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID);
        if policy.force_global_core_memory || pid.is_none() {
            let candidates = [
                self.global_memory_index_path(),
                self.config
                    .data_root
                    .join("memory")
                    .join("global")
                    .join("memory.md"),
            ];
            for path in candidates {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Some(rendered) = format_two_tier_memory_doc(
                        &raw,
                        &path,
                        "全局核心记忆 (memory.md)",
                        head_limit,
                    ) {
                        return rendered;
                    }
                }
            }
            return String::new();
        }
        let pid = pid.unwrap();
        let proj_dir_doc = self
            .config
            .data_root
            .join("memory")
            .join("projects")
            .join(pid)
            .join("memory.md");
        let legacy_proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
        for path in [proj_dir_doc, legacy_proj_doc] {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Some(rendered) = format_two_tier_memory_doc(
                    &raw,
                    &path,
                    &format!("项目核心记忆 ({pid})"),
                    head_limit,
                ) {
                    return rendered;
                }
            }
        }
        String::new()
    }

    /// Loads `SOUL.md` + `USER.md` driven by `MEMORY_PERSONA_ROLE_POLICY_TABLE`.
    pub fn build_explicit_persona_and_user_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
    ) -> Option<String> {
        if !lookup_memory_persona_role_policy(role).inject_soul_and_user_persona {
            return None;
        }
        let raw_soul = std::fs::read_to_string(self.soul_md_path()).ok();
        let raw_user = std::fs::read_to_string(self.user_md_path()).ok();
        let proactive_path = self
            .config
            .data_root
            .join("memory")
            .join("proactive-preferences.md");
        let raw_proactive = std::fs::read_to_string(proactive_path).ok();
        compose_explicit_persona_and_user_prompt_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            role,
            raw_soul.as_deref(),
            raw_user.as_deref(),
            raw_proactive.as_deref(),
        )
    }

    pub fn build_memory_context_prompt(&self, project_id: Option<&str>) -> String {
        let head_limit = DEFAULT_MEMORY_APPROVAL_POLICY_TABLE.core_memory_head_bytes;
        let global_idx = self.global_memory_index_path();
        let global_rendered = std::fs::read_to_string(&global_idx)
            .ok()
            .and_then(|raw| {
                format_two_tier_memory_doc(&raw, &global_idx, "全局核心记忆 (memory.md)", head_limit)
            });
        let project_rendered = project_id
            .filter(|s| !s.trim().is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID)
            .and_then(|pid| {
                let proj_doc =
                    self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
                std::fs::read_to_string(&proj_doc).ok().and_then(|raw| {
                    format_two_tier_memory_doc(
                        &raw,
                        &proj_doc,
                        &format!("项目核心记忆 ({pid})"),
                        head_limit,
                    )
                })
            });
        let memories = self.list_active_memories(project_id);
        compose_memory_context_prompt_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            global_rendered,
            project_rendered,
            &memories,
        )
    }

    pub fn list_pending_memories(&self) -> Vec<Value> {
        let active = self.list_active_memories(None);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::FlatList,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Flat(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn list_pending_memories_grouped(&self, project_id: Option<&str>) -> Value {
        let active = self.list_active_memories(project_id);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::GroupedWithOperations,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Grouped(v)) => v,
            _ => json!({ "items": [], "grouped": [] }),
        }
    }

    /// Lightweight count-only pending memory summary (`summaryOnly=true`) for sidebar badges (`<300 B`).
    pub fn list_pending_memories_summary(&self, project_id: Option<&str>) -> Value {
        let active = self.list_active_memories(project_id);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::SummaryBadgeCounts,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Summary(v)) => v,
            _ => json!({
                "ok": true,
                "summaryOnly": true,
                "total": 0,
                "globalTotal": 0,
                "byProject": {},
            }),
        }
    }

    pub fn revise_pending_memory(
        self: &std::sync::Arc<Self>,
        id: &str,
        comment: &str,
    ) -> Result<Option<String>, crate::KernelError> {
        let pending = self.list_pending_memories();
        let Some(plan) = plan_revise_pending_memory_pure(id, comment, &pending)
            .map_err(crate::KernelError::Invalid)?
        else {
            return Ok(None);
        };
        let _ = self.resolve_pending_memory(&plan.memory_id, false);
        let cwd = self.find_project_cwd(&plan.project_id);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: plan.task_title,
                directive: plan.directive,
                workspace_cwd: cwd,
                project_id: Some(plan.project_id),
                agent_key: Some(plan.memory_agent_key.clone()),
                initial_owner: Some(plan.memory_agent_key),
                creator_id: Some("user".to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        Ok(Some(created.snapshot.task_id))
    }

    pub fn record_memory_review_advice(
        &self,
        id: &str,
        advice: ha_types::MemoryReviewAdvice,
    ) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        m.insert("reviewAdvice".into(), json!(advice));
        self.store.append(&path, "memory.reviewed", m).is_ok()
    }

    pub fn request_memory_independent_review(
        self: &std::sync::Arc<Self>,
        id: &str,
        auto_reject: bool,
    ) -> Result<Option<Value>, crate::KernelError> {
        let active = self.list_active_memories(None);
        let Some(plan) = plan_memory_independent_review_pure(id, auto_reject, &active) else {
            return Ok(None);
        };
        let cwd = self.find_project_cwd(&plan.project_id);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: plan.task_title,
                directive: plan.directive,
                workspace_cwd: cwd,
                project_id: Some(plan.project_id.clone()),
                agent_key: Some(plan.reviewer_key.clone()),
                initial_owner: Some(plan.reviewer_key),
                dispatch_purpose: Some(plan.dispatch_purpose),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        let reviewer_tid = created.snapshot.task_id;
        let advice = ha_types::MemoryReviewAdvice {
            status: "running".to_string(),
            verdict: "pending".to_string(),
            reason: plan.initial_reason,
            auto_rejected: false,
            reviewer_task_id: Some(reviewer_tid.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(&plan.memory_id, advice.clone());
        Ok(Some(json!({
            "ok": true,
            "id": plan.memory_id,
            "projectId": plan.project_id,
            "autoReject": auto_reject,
            "reviewerTaskId": reviewer_tid,
            "reviewAdvice": advice,
        })))
    }

    pub(crate) fn complete_memory_independent_review(
        &self,
        snap: &ha_types::TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some(plan) = plan_complete_memory_independent_review_pure(snap, outcome, summary_note)
        else {
            return false;
        };
        let auto_rejected =
            plan.should_auto_reject && self.resolve_pending_memory(&plan.memory_id, false);
        let advice = build_completed_memory_review_advice_pure(
            &plan,
            auto_rejected,
            &snap.task_id,
            chrono::Utc::now().to_rfc3339(),
        );
        self.record_memory_review_advice(&plan.memory_id, advice);
        if let Err(err) = self.store.append(
            &self.store.journal_path(&snap.task_id),
            "task.closed",
            plan.close_journal_data,
        ) {
            eprintln!(
                "[ha-runtime][memory] failed to append task.closed for memory review {} ({}): {err}",
                snap.task_id, plan.memory_id
            );
        }
        true
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        crate::subjects::s8_knowledge_design::settle_memory_via_chip(self, id, approved, true)
            .is_ok()
    }

    pub(crate) fn persist_admitted_memory_settlement(
        &self,
        admitted: &ha_types::AdmittedMemorySettlement,
    ) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert(
            "id".into(),
            Value::String(admitted.memory.memory_id().to_string()),
        );
        if admitted.track_reflection {
            m.insert("trackReflection".into(), Value::Bool(true));
        }
        let mut ok = match self.store.append(&path, admitted.ledger_event_kind, m) {
            Ok(_) => true,
            Err(e) => {
                eprintln!(
                    "[ha-runtime] resolve_pending_memory append failed for {}: {e}",
                    admitted.memory.memory_id()
                );
                false
            }
        };
        match admitted.target {
            ha_types::MemorySettlementTarget::SkipMissing => {}
            ha_types::MemorySettlementTarget::ErpSkillLedger => {
                if let Some(ref entry) = admitted.entry {
                    ok &= self.sync_erp_skill_memory_settlement(entry, admitted.approved);
                }
            }
            ha_types::MemorySettlementTarget::StandardMemoryDoc => {
                if let Some(ref entry) = admitted.entry {
                    ok &= self.sync_standard_memory_doc_settlement(entry, admitted.approved);
                }
            }
        }
        ok
    }

    fn sync_erp_skill_memory_settlement(&self, entry: &MemoryEntry, approved: bool) -> bool {
        let mut ok = true;
        let erp_ledger =
            self.memory_target_file(&MemoryTargetScope::ErpSkill, entry.project_id.as_deref());
        let skill_tag = entry
            .target_skill
            .as_deref()
            .map(|s| format!("[Skill: {s}] "))
            .unwrap_or_default();

        if approved {
            let existing = std::fs::read_to_string(&erp_ledger).unwrap_or_default();
            if let Some(updated) = upsert_marked_markdown_bullet(
                &existing,
                &entry.id,
                &skill_tag,
                &entry.title,
                &entry.content,
            ) {
                if let Err(e) = ha_store::write_file_atomic(&erp_ledger, &updated) {
                    eprintln!(
                        "[ha-runtime] failed to write approved ERP memory ledger {}: {e}",
                        erp_ledger.display()
                    );
                    ok = false;
                }
            }
            if let Some(ref slug) = entry.target_skill {
                for skill_path in self.erp_skill_target_files(slug, entry.project_id.as_deref()) {
                    let existing_opt = std::fs::read_to_string(&skill_path).ok();
                    if let Some(updated) = upsert_erp_skill_markdown_section(
                        existing_opt.as_deref(),
                        slug,
                        ha_config::APPROVED_SKILL_UPDATES_MARKER,
                        &entry.id,
                        &entry.title,
                        &entry.content,
                    ) {
                        if let Err(e) = ha_store::write_file_atomic(&skill_path, &updated) {
                            eprintln!(
                                "[ha-runtime] failed to update approved ERP skill doc {}: {e}",
                                skill_path.display()
                            );
                            ok = false;
                        }
                    }
                }
            }
        } else {
            let mut clean_paths = vec![erp_ledger];
            if let Some(ref slug) = entry.target_skill {
                clean_paths.extend(self.erp_skill_target_files(slug, entry.project_id.as_deref()));
            }
            for p in clean_paths {
                if let Ok(existing) = std::fs::read_to_string(&p) {
                    if let Some(cleaned) = strip_marked_markdown_block(&existing, &entry.id) {
                        if let Err(err) = ha_store::write_file_atomic(&p, &cleaned) {
                            eprintln!(
                                "[ha-runtime] failed to clean removed ERP skill update {}: {err}",
                                p.display()
                            );
                            ok = false;
                        }
                    }
                }
            }
        }
        ok
    }

    fn sync_standard_memory_doc_settlement(&self, entry: &MemoryEntry, approved: bool) -> bool {
        let target = PathBuf::from(&entry.target_file);
        if approved {
            let existing = std::fs::read_to_string(&target).unwrap_or_default();
            if let Some(updated) = upsert_marked_markdown_bullet(
                &existing,
                &entry.id,
                "",
                &entry.title,
                &entry.content,
            ) {
                if let Err(e) = ha_store::write_file_atomic(&target, &updated) {
                    eprintln!(
                        "[ha-runtime] failed to write approved memory {}: {e}",
                        target.display()
                    );
                    return false;
                }
            }
        } else if let Ok(existing) = std::fs::read_to_string(&target) {
            if let Some(cleaned) = strip_marked_markdown_block(&existing, &entry.id) {
                if let Err(err) = ha_store::write_file_atomic(&target, &cleaned) {
                    eprintln!(
                        "[ha-runtime] failed to clean removed memory {}: {err}",
                        target.display()
                    );
                    return false;
                }
            }
        }
        true
    }

    pub fn schedule_rejection_habit_reflection(self: &std::sync::Arc<Self>, debounce_secs: u64) {
        use std::sync::atomic::Ordering;
        let gen = self.rejection_reflection_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(debounce_secs)).await;
            if rt.rejection_reflection_gen.load(Ordering::SeqCst) == gen {
                let _ = rt.trigger_rejection_habit_reflection();
            }
        });
    }
}
