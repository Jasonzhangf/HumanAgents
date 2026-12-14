use super::*;
use crate::CreateTrustLevel;
use ha_operators::fsm::{
    dag_next, MemoryApprovalSettlementBranch, MemoryApprovalSettlementNode,
    MEMORY_APPROVAL_SETTLEMENT_DAG,
};
use ha_operators::memory_lifecycle_op::{
    evaluate_memory_review_verdict, extract_erp_friction_signal_from_entry,
    is_meta_reflection_proposal, lookup_memory_persona_role_policy, lookup_memory_scope_spec,
    strip_marked_markdown_block, upsert_erp_skill_markdown_section, upsert_marked_markdown_bullet,
};

impl KernelRuntime {
    pub fn propose_memory_for_approval(
        &self,
        scope: MemoryTargetScope,
        project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> MemoryEntry {
        self.propose_memory_for_approval_with_skill(scope, project_id, task_id, title, content, None)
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
        let target_path = if effective_scope == MemoryTargetScope::ErpSkill {
            if let Some(ref slug) = normalized_skill {
                self.config
                    .data_root
                    .join("skills")
                    .join(slug)
                    .join("SKILL.md")
            } else {
                self.memory_target_file(&effective_scope, Some(&effective_proj))
            }
        } else {
            self.memory_target_file(&effective_scope, Some(&effective_proj))
        };
        let creator_id = task_id
            .and_then(|tid| self.get_task(tid))
            .and_then(|t| t.snapshot.creator_id);
        let is_meta_reflection =
            is_meta_reflection_proposal(creator_id.as_deref(), false, title);
        let entry = MemoryEntry {
            id: format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            scope: effective_scope,
            project_id: Some(effective_proj),
            task_id: task_id.map(ToString::to_string),
            checkpoint_id: None,
            title: title.to_string(),
            content: content.trim().to_string(),
            target_skill: normalized_skill,
            target_file: target_path.display().to_string(),
            status: MemoryApprovalStatus::Pending,
            approved: false,
            created_at: chrono::Utc::now().to_rfc3339(),
            review_advice: None,
            is_meta_reflection,
        };
        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if let Ok(Value::Object(map)) = serde_json::to_value(&entry) {
            let mut m = BTreeMap::new();
            for (k, v) in map {
                m.insert(k, v);
            }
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
                let _ = rt.run_daily_backup();
                let _ = rt.run_daily_midnight_consolidation();
            }
        });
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
        let mut signals: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for tid in target_tids {
            for e in self.store.replay(&self.store.journal_path(&tid)) {
                if signals.len() >= 8 {
                    break;
                }
                if let Some((dedupe_key, line)) = extract_erp_friction_signal_from_entry(&tid, &e) {
                    if seen.insert(dedupe_key) {
                        signals.push(line);
                    }
                }
            }
        }
        signals
    }

    pub fn activate_memory_agent_for_closed_task(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) -> Option<String> {
        let has_substantive_delivery = closed
            .checkpoint
            .as_ref()
            .map(|c| !c.summary.trim().is_empty())
            .unwrap_or(false)
            || !closed.output.trim().is_empty();
        let verdict = ha_operators::fsm::evaluate_memory_curation_trigger(
            ha_operators::fsm::MemoryCurationTriggerFacts {
                outcome_is_succeeded: outcome == "succeeded",
                stage_is_closed: closed.stage == Some(ha_types::TaskStage::Closed),
                is_top_level_user_task: closed.parent_task_id.is_none()
                    && closed.subagent_role.is_none()
                    && closed.creator_id.as_deref() == Some("user"),
                skips_memory_curation: closed.skips_memory_curation(),
                has_substantive_delivery,
            },
        );
        if verdict != ha_operators::fsm::MemoryCurationVerdict::AllowBackgroundSilent {
            return None;
        }
        let marker = format!("[记忆审计:{}]", closed.task_id);
        {
            let st = self.read_state();
            if st
                .tasks
                .values()
                .any(|t| !t.archived && t.title.starts_with(&marker))
            {
                return None;
            }
        }
        let proj_id = closed
            .project_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let memory_agent_key =
            ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);
        let cwd = closed
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(&proj_id));
        let summary = closed
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(closed.output.as_str());
        let clipped_title: String = closed.title.chars().take(40).collect();
        let user_signals = self.recent_user_conversation_signals_since(
            Some(&proj_id),
            8,
            Some(closed.created_at.as_str()),
        );
        let user_signal_block = if user_signals.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[本任务期用户会话信号（观察用户关注点、不关注点与高频纠偏）]\n{}",
                user_signals.join("\n")
            )
        };
        let erp_friction_signals = self.collect_erp_friction_signals_for_task(&closed.task_id);
        let erp_friction_block = if erp_friction_signals.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[本任务期 ERP 流程摩擦与执行错误信号（门禁拒收 / 工具失败 / Review 打回）]\n{}",
                erp_friction_signals.join("\n")
            )
        };
        let readonly_scope_block = if closed.delivery_outcome
            == Some(ha_types::DeliveryOutcome::InvestigatedOnly)
        {
            "\n\n[本次闭环范围] 原任务交付类型为只读调研（investigated_only），未修改源码或运行态服务；请跳过代码库漂移扫描与本地 daemon HTTP 探测，仅评估是否存在高价值长期记忆或工作流摩擦。"
        } else {
            ""
        };
        let freshness_check_clause = if ha_types::is_global_project(&proj_id) {
            "2. 全局总控处理中心记忆更新核查：对照现有 `global_memory` 与 `user_preference`，逐项检查「全局总控处理中心节点」的定位与职责、跨项目协作规范、工作区/多机环境拓扑及用户长期偏好是否有新增、变更或过时条目需要更新；仅当确有真实增量或纠偏时调用 `memory.propose_approval`（并写明更新/替代点），无变化则不重复提交；"
        } else {
            "2. 项目记忆与全局总控记忆更新核查：对照现有 `project_memory`（本项目定位、唯一 owner、架构边界与核心流程）以及 `global_memory` / `user_preference`（跨项目通用原则、用户长期偏好与全局协作/拓扑变化），检查是否有需要新增、更新或替代过时条目的内容；仅当确有真实增量或纠偏时调用 `memory.propose_approval`，无变化则不重复提交；"
        };
        let audit_directive = format!(
            "[任务结案触发 · 独立记忆与 ERP 流程演进审计]\n已关闭任务：「{}」（{}，结果：{}）\n结案摘要：{}{}{}{}\n\n请作为独立只读的记忆审计 Agent（{}），严格遵循 `memory-curation` Skill 与已审批用户偏好执行以下 6 项扫描：\n1. 语义与架构审计：若本次任务修改了源码或交付契约，核对改动是否符合项目架构、唯一 owner 与语义不变量；若仅做只读调研则跳过代码漂移全量重扫；\n{freshness_check_clause}\n3. ERP 流程与 Skill 进化优化（让 Agent 执行不用猜、流程更顺）：结合上方「ERP 流程摩擦与执行错误信号」、任务执行轨迹与现有 Skill（`internal-collaboration-ticket`、`ceo-explicit-routing`、`concurrent-dag-scheduling`、`internal-tools` 及项目 `.agents/skills/`），检查各角色（CEO / 显式 / 隐式 / Worker / Reviewer）在本次执行中哪些环节做错了、猜错了、反复试错或因流程文档不清导致卡顿；若发现可消除猜测、理顺状态流转或补齐明确选项的具体流程改进，调用 `memory.propose_approval(scope=\"erp_skill\", targetSkill=\"<目标 Skill 名>\", title=\"...\", content=\"...\")` 提交至记忆审批中心（用户批准后，内核将自动更新该 Skill 文档并归档至 `memory/erp-improvements.md`，下次执行立即生效）；\n4. 第一宝贵资产优先筛选（Ontology + 用户记忆习惯画像 + 重点防复发规则）：对照现有记忆与上方本任务期用户会话信号，仅当发现**现有记忆中缺失且高价值**的内容时，才将其**抽象为“在什么情况下做什么/禁做什么”的共有行为规则**并调用 `memory.propose_approval` 提交用户审批：\n   (a) 项目 Ontology、架构边界与流程真实规律（第一优先，经代码核实）；\n   (b) 用户在该项目中的关注点/不关注点、高频纠偏规律与筛选习惯（第一优先，结合会话对话）；\n   (c) 重点错误/痛苦记忆的抽象防复发规则。\n   (d) 项目记忆与全局记忆归属红线：即使任务由 CEO 发起，只要该记忆对应某个具体项目（或由 CEO 派发给具体项目执行的工单/子任务），必须使用 `scope=\"project_memory\"` 并填具体项目的 `projectId`，严禁归入 `global_memory`；只有跨所有项目通用的原则、全局总控协作规范与多机/工作区拓扑才归入 `global_memory`。\n5. 零过程流水账与无关探测禁令：严禁提交单次任务、票号、PR、分支或 commit 的具体执行过程描述，严禁提交启动诊断/自检、状态核对、常规交付摘要、宿主机 CPU/GPU/内存/磁盘遥测或探测本机 daemon HTTP 接口。若无法抽象为长期可复用的共有行为规则、ERP Skill 改进或真实记忆更新，不要调用 `memory.propose_approval`；\n6. 审计收口：完成后调用 turn.end 输出简洁审计结论（说明是否发现架构漂移、ERP 执行摩擦与 Skill 优化提案以及是否提交了高价值审批项）。记忆 Agent 独立运行，不阻塞交付，也不替主任务宣称完成。",
            closed.title, closed.task_id, outcome, summary, erp_friction_block, user_signal_block, readonly_scope_block, memory_agent_key
        );
        let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: memory_agent_key.clone(),
            project_id: Some(proj_id.clone()),
            category: ha_types::InboxCategory::Memory,
            priority: ha_types::InboxPriority::P2,
            title: format!("{marker} {clipped_title}"),
            summary: summary.chars().take(240).collect(),
            source: "framework-memory-auditor".into(),
            dedupe_key: Some(format!("memory_task:{}", closed.task_id)),
            ref_task_id: Some(closed.task_id.clone()),
            ref_ticket_id: closed.ticket_id.clone(),
        });
        let memory_busy = {
            let st = self.read_state();
            st.tasks.values().any(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.agent_key.as_deref() == Some(memory_agent_key.as_str())
                    && matches!(
                        Self::effective_task_status_in_state(&st, t),
                        ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Created
                    )
            })
        };
        if memory_busy {
            return None;
        }
        let created = self
            .create_task(
                crate::TaskCreateInput {
                    title: format!("{marker} {clipped_title}"),
                    directive: audit_directive,
                    project_id: Some(proj_id),
                    parent_task_id: None,
                    dispatch_purpose: Some(ha_types::DispatchPurpose {
                        kind: ha_types::DispatchPurposeKind::MemoryAudit,
                        source_task_id: Some(closed.task_id.clone()),
                        target_id: Some(closed.task_id.clone()),
                    }),
                    initial_owner: Some(memory_agent_key.clone()),
                    agent_key: Some(memory_agent_key.clone()),
                    task_category: Some(ha_types::TaskCategory::MemoryAudit),
                    workspace_cwd: cwd,
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .ok()?;
        Some(created.snapshot.task_id)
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

    fn read_capped_md(path: &std::path::Path, max_chars: usize) -> Option<String> {
        let raw = std::fs::read_to_string(path).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let clipped: String = trimmed.chars().take(max_chars).collect();
        Some(if trimmed.chars().count() > max_chars {
            format!("{clipped}\n...(truncated)")
        } else {
            clipped
        })
    }

    /// Cache-friendly scoped core memory loader driven by `MEMORY_PERSONA_ROLE_POLICY_TABLE`.
    pub fn build_scoped_core_memory_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
    ) -> String {
        let policy = lookup_memory_persona_role_policy(role);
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
                    if let Some(rendered) =
                        format_two_tier_memory_doc(&raw, &path, "全局核心记忆 (memory.md)", 1000)
                    {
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
                    1000,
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
        let soul = Self::read_capped_md(&self.soul_md_path(), 4000);
        // Never fall back to `user-preferences.md` (which stores Memory Agent screening rules);
        // only explicit `USER.md` and `proactive-preferences.md` belong in Explicit/CEO prompts.
        let mut user = Self::read_capped_md(&self.user_md_path(), 4000);
        let proactive_path = self
            .config
            .data_root
            .join("memory")
            .join("proactive-preferences.md");
        if let Some(proactive) = Self::read_capped_md(&proactive_path, 2000) {
            user = Some(match user {
                Some(existing) => {
                    format!("{existing}\n\n## Proactive & Notification Preferences\n{proactive}")
                }
                None => format!("## Proactive & Notification Preferences\n{proactive}"),
            });
        }
        ha_operators::context_op::build_persona_and_user_reference_message(
            soul.as_deref(),
            user.as_deref(),
        )
    }

    pub fn build_memory_context_prompt(&self, project_id: Option<&str>) -> String {
        let mut sections = Vec::<String>::new();

        let global_idx = self.global_memory_index_path();
        if let Ok(raw) = std::fs::read_to_string(&global_idx) {
            if let Some(rendered) =
                format_two_tier_memory_doc(&raw, &global_idx, "全局核心记忆 (memory.md)", 1000)
            {
                sections.push(rendered);
            }
        }

        if let Some(pid) =
            project_id.filter(|s| !s.trim().is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID)
        {
            let proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
            if let Ok(raw) = std::fs::read_to_string(&proj_doc) {
                if let Some(rendered) = format_two_tier_memory_doc(
                    &raw,
                    &proj_doc,
                    &format!("项目核心记忆 ({pid})"),
                    1000,
                ) {
                    sections.push(rendered);
                }
            }
        }

        let memories = self.list_active_memories(project_id);
        if !memories.is_empty() {
            let mut lines =
                vec!["# Memory Context (Layer 1 Stream + Curated Memories)".to_string()];
            for m in memories.iter().rev().take(24) {
                let tag = if m.approved { "[已审批]" } else { "[未审批]" };
                let scope_label = lookup_memory_scope_spec(m.scope.clone()).context_label;
                lines.push(format!("- {tag}[{scope_label}] {}: {}", m.title, m.content));
            }
            sections.push(lines.join("\n"));
        }

        sections.join("\n\n")
    }

    pub fn list_pending_memories(&self) -> Vec<Value> {
        self.list_active_memories(None)
            .into_iter()
            .filter(|m| {
                !m.approved
                    && ha_operators::fsm::is_memory_approval_op_enabled(
                        m.status,
                        ha_operators::fsm::MemoryApprovalOp::HumanApprove,
                    )
            })
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect()
    }

    pub fn list_pending_memories_grouped(&self, project_id: Option<&str>) -> Value {
        let items: Vec<MemoryEntry> = self
            .list_active_memories(project_id)
            .into_iter()
            .filter(|m| {
                !m.approved
                    && ha_operators::fsm::is_memory_approval_op_enabled(
                        m.status,
                        ha_operators::fsm::MemoryApprovalOp::HumanApprove,
                    )
            })
            .collect();
        let mut by_scope: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
        let mut items_json: Vec<Value> = Vec::with_capacity(items.len());
        for item in &items {
            let key = lookup_memory_scope_spec(item.scope.clone()).grouped_label;
            if let Ok(mut v) = serde_json::to_value(item) {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "availableOperations".into(),
                        json!(ha_operators::fsm::enabled_memory_approval_operations(item)),
                    );
                }
                items_json.push(v.clone());
                by_scope.entry(key).or_default().push(v);
            }
        }
        let grouped: Vec<Value> = by_scope
            .into_iter()
            .map(|(group, entries)| json!({ "group": group, "items": entries }))
            .collect();
        json!({ "items": items_json, "grouped": grouped })
    }

    /// Lightweight count-only pending memory summary (`summaryOnly=true`) for sidebar badges (`<300 B`).
    pub fn list_pending_memories_summary(&self, project_id: Option<&str>) -> Value {
        let mut by_project: BTreeMap<String, usize> = BTreeMap::new();
        let mut global_count = 0usize;
        let mut total = 0usize;
        for m in self.list_active_memories(project_id) {
            if m.approved
                || !ha_operators::fsm::is_memory_approval_op_enabled(
                    m.status,
                    ha_operators::fsm::MemoryApprovalOp::HumanApprove,
                )
            {
                continue;
            }
            total += 1;
            if m.scope == ha_types::MemoryTargetScope::ProjectMemory {
                if let Some(pid) = m.project_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    *by_project.entry(pid.to_string()).or_insert(0) += 1;
                    continue;
                }
            }
            global_count += 1;
        }
        json!({
            "ok": true,
            "summaryOnly": true,
            "total": total,
            "globalTotal": global_count,
            "byProject": by_project,
        })
    }

    pub fn revise_pending_memory(
        self: &std::sync::Arc<Self>,
        id: &str,
        comment: &str,
    ) -> Result<Option<String>, crate::KernelError> {
        let trimmed = comment.trim();
        if trimmed.is_empty() {
            return Err(crate::KernelError::Invalid("修改意见不能为空".into()));
        }
        let target = self
            .list_pending_memories()
            .into_iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id));
        let Some(entry) = target else {
            return Ok(None);
        };
        let _ = self.resolve_pending_memory(id, false);
        let pid = entry
            .get("projectId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let mem_agent = ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Memory);
        let scope_str = entry
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("project_memory");
        let target_skill_hint = entry
            .get("targetSkill")
            .and_then(|v| v.as_str())
            .map(|s| format!(", targetSkill=\"{s}\""))
            .unwrap_or_default();
        let orig_title = entry
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("未命名记忆提案");
        let orig_content = entry.get("content").and_then(|v| v.as_str()).unwrap_or("");
        let directive = format!(
            "[记忆修订 · 按用户意见重新整理]\n用户对原待审批记忆提案给出了修改意见，请你按意见重新提炼并再次调用 `memory.propose_approval(scope=\"{scope_str}\", projectId=\"{pid}\"{target_skill_hint}, title=\"...\", content=\"...\")` 提交新版提案，完成后立即 `turn.end`。\n\n【原标题】{}\n【原内容】\n{}\n\n【用户修改意见】\n{}\n\n要求：\n1. 严格遵循用户修改意见；\n2. 只保留项目级抽象、有价值的方法或高价值规则，去除日常流水账；\n3. 使用清晰易读的 Markdown 结构（如 `### 适用场景`、`### 核心方法或抽象规则`、`### 价值与边界`）。",
            orig_title, orig_content, trimmed
        );
        let cwd = self.find_project_cwd(&pid);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[记忆修订] {orig_title}"),
                directive,
                workspace_cwd: cwd,
                project_id: Some(pid),
                agent_key: Some(mem_agent.clone()),
                initial_owner: Some(mem_agent),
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
        let entry_opt = self.list_active_memories(None).into_iter().find(|m| {
            m.id == id
                && !m.approved
                && ha_operators::fsm::is_memory_approval_op_enabled(
                    m.status,
                    ha_operators::fsm::MemoryApprovalOp::HumanApprove,
                )
        });
        let Some(entry) = entry_opt else {
            return Ok(None);
        };
        let pid = entry
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let cwd = self.find_project_cwd(&pid);
        let reviewer_key = ha_types::reviewer_agent_for_project(&pid);
        let scope_label = lookup_memory_scope_spec(entry.scope.clone()).audit_label;
        let auto_flag = if auto_reject { "auto" } else { "manual" };
        let directive = format!(
            "[记忆提案独立审计 · 只读 Reviewer]\n            你是独立的只读 Reviewer，请核查下面这条待审批记忆提案（与项目显式 Agent / 隐式编排无关，严禁改代码或操作任何工单）：\n            - 提案 ID：{id}\n            - 目标项目：{pid}\n            - 归属：{scope_label}\n            - 标题：{}\n            - 内容：\n{}\n\n            请严格按四项标准执行只读核查：\n            1. 价值与高级抽象判定：必须属于可长期复用的高级抽象、架构不变量、边界规则、方法论或高价值防复发原则；凡是单次任务流水账、执行过程播报、票号/PR/commit/状态计数流水、或与现有记忆重复的冗余条目，一律判 REJECT；\n            2. 事实正确性核验：对照当前代码库与既有记忆，核对文件路径、符号、架构约束或规则是否真实存在且未过时，严禁虚构或过期结论入库；\n            3. 归属边界核验：特定项目实现细节不得混入全局记忆（global_memory），用户习惯偏好须归入 user_preference；\n            4. 严禁修改任何文件，严禁调用 ask.user / permission.request；核查完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`。\n            5. `summary` 第一行必须严格以以下三者之一开头：\n               - `VERDICT: APPROVE`（高价值、高级抽象、事实正确、归属准确，建议直接批准入库）\n               - `VERDICT: REVISE`（核心有价值但抽象度不够、表述夹杂流水或归属需修正，建议打回记忆 Agent 重整，并给出明确改写方向）\n               - `VERDICT: REJECT`（纯过程流水账、过时/虚构/重复、完全无长期价值，建议直接拒绝）\n               随后换行给出 2–4 句简洁、带真实代码/记忆证据的审计理由与修改建议。",
            entry.title, entry.content
        );
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[记忆独立审计] {}", entry.title),
                directive,
                workspace_cwd: cwd,
                project_id: Some(pid.clone()),
                agent_key: Some(reviewer_key.clone()),
                initial_owner: Some(reviewer_key),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::MemoryReview,
                    source_task_id: None,
                    target_id: Some(format!("{id}:{auto_flag}")),
                }),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        let reviewer_tid = created.snapshot.task_id.clone();
        let advice = ha_types::MemoryReviewAdvice {
            status: "running".to_string(),
            verdict: "pending".to_string(),
            reason: format!(
                "已并发派发独立 Reviewer 核查{}...",
                if auto_reject { "（开启自动拒绝）" } else { "" }
            ),
            auto_rejected: false,
            reviewer_task_id: Some(reviewer_tid.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(id, advice.clone());
        Ok(Some(json!({
            "ok": true,
            "id": id,
            "projectId": pid,
            "autoReject": auto_reject,
            "reviewerTaskId": reviewer_tid,
            "reviewAdvice": advice,
        })))
    }

    /// Callback invoked when a `MemoryReview` Reviewer task finishes, driven by
    /// `MEMORY_REVIEW_VERDICT_DECISION_TABLE`.
    pub(crate) fn complete_memory_independent_review(
        &self,
        snap: &ha_types::TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some(rest) = snap
            .dispatch_purpose
            .as_ref()
            .filter(|d| d.kind == ha_types::DispatchPurposeKind::MemoryReview)
            .and_then(|d| d.target_id.as_deref())
        else {
            return false;
        };
        let mut parts = rest.splitn(2, ':');
        let mem_id = parts.next().unwrap_or("").trim();
        let auto_reject = parts.next().unwrap_or("manual").trim() == "auto";
        if mem_id.is_empty() {
            return false;
        }

        let (rule, reason) = evaluate_memory_review_verdict(outcome, summary_note, auto_reject);
        let auto_rejected = rule.should_auto_reject && self.resolve_pending_memory(mem_id, false);
        let advice = ha_types::MemoryReviewAdvice {
            status: rule.advice_status.to_string(),
            verdict: rule.verdict_code.to_string(),
            reason,
            auto_rejected,
            reviewer_task_id: Some(snap.task_id.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(mem_id, advice);

        let mut close_map = BTreeMap::new();
        close_map.insert("outcome".into(), Value::String(outcome.to_string()));
        close_map.insert(
            "summary".into(),
            Value::String(summary_note.trim().to_string()),
        );
        close_map.insert(
            "closedBy".into(),
            Value::String("framework-memory-reviewer".into()),
        );
        let _ = self
            .store
            .append(&self.store.journal_path(&snap.task_id), "task.closed", close_map);
        true
    }

    /// Settles human approval/rejection of a memory proposal by walking
    /// `MEMORY_APPROVAL_SETTLEMENT_DAG` via `dag_next`.
    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        let mut node = MEMORY_APPROVAL_SETTLEMENT_DAG.entry;
        let mut entry_opt: Option<MemoryEntry> = None;
        let mut ok = false;

        while node != MEMORY_APPROVAL_SETTLEMENT_DAG.exit {
            let branch = match node {
                MemoryApprovalSettlementNode::ValidateApprovalTransition => {
                    entry_opt = self.list_active_memories(None).into_iter().find(|m| m.id == id);
                    let valid = entry_opt.as_ref().map_or(true, |entry| {
                        let op = if approved {
                            ha_operators::fsm::MemoryApprovalOp::HumanApprove
                        } else {
                            ha_operators::fsm::MemoryApprovalOp::HumanReject
                        };
                        ha_operators::fsm::evaluate_memory_approval_transition(entry, op, true)
                            .is_ok()
                    });
                    if valid {
                        MemoryApprovalSettlementBranch::ValidTransition
                    } else {
                        ok = false;
                        MemoryApprovalSettlementBranch::Denied
                    }
                }
                MemoryApprovalSettlementNode::AppendPendingLedgerEvent => {
                    let path = self.config.data_root.join("memory").join("pending.jsonl");
                    let mut m = BTreeMap::new();
                    m.insert("id".into(), Value::String(id.to_string()));
                    let kind = if approved {
                        "memory.approved"
                    } else {
                        let is_meta = entry_opt.as_ref().is_some_and(|e| {
                            is_meta_reflection_proposal(None, e.is_meta_reflection, &e.title)
                        });
                        if !is_meta {
                            m.insert("trackReflection".into(), Value::Bool(true));
                        }
                        "memory.removed"
                    };
                    ok = match self.store.append(&path, kind, m) {
                        Ok(_) => true,
                        Err(e) => {
                            eprintln!(
                                "[ha-runtime] resolve_pending_memory append failed for {id}: {e}"
                            );
                            false
                        }
                    };
                    match entry_opt.as_ref() {
                        None => MemoryApprovalSettlementBranch::NoMatchingEntry,
                        Some(e) if e.scope == MemoryTargetScope::ErpSkill => {
                            MemoryApprovalSettlementBranch::ErpSkillScope
                        }
                        Some(_) => MemoryApprovalSettlementBranch::StandardDocScope,
                    }
                }
                MemoryApprovalSettlementNode::SyncErpSkillLedgerAndDocs => {
                    if let Some(ref entry) = entry_opt {
                        ok &= self.sync_erp_skill_memory_settlement(entry, approved);
                    }
                    MemoryApprovalSettlementBranch::Next
                }
                MemoryApprovalSettlementNode::SyncStandardMemoryDoc => {
                    if let Some(ref entry) = entry_opt {
                        ok &= self.sync_standard_memory_doc_settlement(entry, approved);
                    }
                    MemoryApprovalSettlementBranch::Next
                }
                MemoryApprovalSettlementNode::FinalizeMemorySettlement => break,
            };
            node = dag_next(&MEMORY_APPROVAL_SETTLEMENT_DAG, node, branch)
                .unwrap_or(MemoryApprovalSettlementNode::FinalizeMemorySettlement);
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
