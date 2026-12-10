use crate::CreateTrustLevel;
use super::*;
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
        let normalized_skill = target_skill
            .and_then(|raw| Self::sanitize_erp_skill_slug(raw).ok());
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
        let is_meta_reflection = task_id
            .and_then(|tid| self.get_task(tid))
            .map(|t| t.snapshot.creator_id.as_deref() == Some("framework-memory-auditor"))
            .unwrap_or(false)
            || title.starts_with("用户对记忆 Agent")
            || title.starts_with("用户记忆筛选偏好");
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
                eprintln!("[ha-runtime] failed to persist memory.pending {}: {e}", entry.id);
            }
        }
        entry
    }

    /// Daily midnight consolidation: NEVER auto-dump raw 15-task event logs into Memory Approval.
    /// Routine "what happened today" summaries have no durable value; only genuine project-level
    /// abstractions, reusable methods, and architecture rules proposed by the Memory Agent belong
    /// in the approval queue.
    pub fn run_daily_midnight_consolidation(&self) -> Option<MemoryEntry> {
        self.cleanup_expired_playground_tmp();
        // The Option is prompt text, not a persistence receipt; system_metrics.rs records the
        // real archive failures, so this entry point only requests the sample archive.
        self.record_periodic_host_resource_summary("midnight_consolidation");
        None
    }

    /// Spawn a zero-polling background timer that wakes once per day at local 00:00:05
    /// to run CEO's cross-project daily memory consolidation.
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
                if let Err(e) = rt.run_daily_backup() {
                    eprintln!(
                        "[ha-runtime] midnight run_daily_backup failed for {}: {e}",
                        rt.config.data_root.display()
                    );
                }
                // Currently always returns None and only triggers the resource recording above;
                // it never proposes memory automatically.
                rt.run_daily_midnight_consolidation();
            }
        });
    }

    /// Collects real ERP workflow friction signals (gate rejections, wrong tool calls,
    /// review bounces) from `root_task_id` and its direct child subtree so the Memory Agent
    /// can learn where agents guessed or erred and propose concrete Skill/ERP doc updates.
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
            let entries = self.store.replay(&self.store.journal_path(&tid));
            for e in entries {
                if signals.len() >= 8 {
                    break;
                }
                if e.kind == "tool.result" {
                    let ok_flag = e.data.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
                    if !ok_flag {
                        let tool_name = e
                            .data
                            .get("name")
                            .or_else(|| e.data.get("tool"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool");
                        let raw_out = e
                            .data
                            .get("output")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        let first_line: String = raw_out
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(180)
                            .collect();
                        if !first_line.is_empty() {
                            let key = format!("{tool_name}:{first_line}");
                            if seen.insert(key) {
                                signals.push(format!("- [工具拒收 `{tool_name}` @ {tid}] {first_line}"));
                            }
                        }
                    }
                } else if e.kind == "review.receipt" {
                    let verdict = e
                        .data
                        .get("verdict")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if verdict == "rejected" {
                        let summary: String = e
                            .data
                            .get("summary")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .chars()
                            .take(180)
                            .collect();
                        let key = format!("review_rej:{summary}");
                        if seen.insert(key) {
                            signals.push(format!("- [Review 打回 @ {tid}] {summary}"));
                        }
                    }
                }
            }
        }
        signals
    }

    /// Activate the project's independent Memory Agent (`<projectId>:memory`) whenever a
    /// top-level task closes (succeeded/failed) so it actively scans semantics, architecture,
    /// project skills, and project memory — without blocking delivery or recursing on itself.
    pub fn activate_memory_agent_for_closed_task(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) -> Result<Option<String>, crate::KernelError> {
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
            return Ok(None);
        }
        let marker = format!("[记忆审计:{}]", closed.task_id);
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if st
                .tasks
                .values()
                .any(|t| !t.archived && t.title.starts_with(&marker))
            {
                return Ok(None);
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
        let user_signals = self.recent_user_conversation_signals(Some(&proj_id), 8);
        let user_signal_block = if user_signals.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[本项目近期用户会话信号（观察用户关注点、不关注点与高频纠偏）]\n{}",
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
        let host_resource_block = self
            .record_periodic_host_resource_summary("memory_agent_patrol")
            .map(|summary_text| {
                format!(
                    "\n\n[本机资源状态与任务期 Agent 占用变化估算（已自动归档至 ~/.humanagent/memory/host-resource-summary.md）]\n{summary_text}"
                )
            })
            .unwrap_or_default();
        let freshness_check_clause = if ha_types::is_global_project(&proj_id) {
            "2. 全局总控处理中心记忆更新核查：对照现有 `global_memory` 与 `user_preference`，逐项检查「全局总控处理中心节点」的定位与职责、跨项目协作规范、工作区/多机环境拓扑及用户长期偏好是否有新增、变更或过时条目需要更新；仅当确有真实增量或纠偏时调用 `memory.propose_approval`（并写明更新/替代点），无变化则不重复提交；"
        } else {
            "2. 项目记忆与全局总控记忆更新核查：对照现有 `project_memory`（本项目定位、唯一 owner、架构边界与核心流程）以及 `global_memory` / `user_preference`（跨项目通用原则、用户长期偏好与全局协作/拓扑变化），检查是否有需要新增、更新或替代过时条目的内容；仅当确有真实增量或纠偏时调用 `memory.propose_approval`，无变化则不重复提交；"
        };
        let audit_directive = format!(
            "[任务结案触发 · 独立记忆与 ERP 流程演进审计]\n已关闭任务：「{}」（{}，结果：{}）\n结案摘要：{}{}{}{}\n\n请作为独立只读的记忆审计 Agent（{}），严格遵循 `memory-curation` Skill 与已审批用户偏好执行以下 7 项扫描：\n1. 语义与架构审计：调用 task.inspect / checkpoint.read / session.list / code.query / code.search / file.read，核对本次任务及全部子任务的改动是否符合项目架构、唯一 owner 与语义不变量；如发现代码与语义漂移，立即通过 comm.send 通知本项目显式与隐式 Agent 自动修复；\n{freshness_check_clause}\n3. ERP 流程与 Skill 进化优化（让 Agent 执行不用猜、流程更顺）：结合上方「ERP 流程摩擦与执行错误信号」、任务执行轨迹与现有 Skill（`internal-collaboration-ticket`、`ceo-explicit-routing`、`concurrent-dag-scheduling`、`internal-tools` 及项目 `.agents/skills/`），检查各角色（CEO / 显式 / 隐式 / Worker / Reviewer）在本次执行中哪些环节做错了、猜错了、反复试错或因流程文档不清导致卡顿；若发现可消除猜测、理顺状态流转或补齐明确选项的具体流程改进，调用 `memory.propose_approval(scope=\"erp_skill\", targetSkill=\"<目标 Skill 名>\", title=\"...\", content=\"...\")` 提交至记忆审批中心（用户批准后，内核将自动更新该 Skill 文档并归档至 `memory/erp-improvements.md`，下次执行立即生效）；\n4. 第一宝贵资产优先筛选（Ontology + 用户记忆习惯画像 + 重点防复发规则）：对照现有记忆与上方用户会话信号，仅当发现**现有记忆中缺失且高价值**的内容时，才将其**抽象为“在什么情况下做什么/禁做什么”的共有行为规则**并调用 `memory.propose_approval` 提交用户审批：\n   (a) 项目 Ontology、架构边界与流程真实规律（第一优先，经代码核实）；\n   (b) 用户在该项目中的关注点/不关注点、高频纠偏规律与筛选习惯（第一优先，结合会话对话）；\n   (c) 重点错误/痛苦记忆的抽象防复发规则。\n   (d) 项目记忆与全局记忆归属红线：即使任务由 CEO 发起，只要该记忆对应某个具体项目（或由 CEO 派发给具体项目执行的工单/子任务），必须使用 `scope=\"project_memory\"` 并填具体项目的 `projectId`，严禁归入 `global_memory`；只有跨所有项目通用的原则、全局总控协作规范与多机/工作区拓扑才归入 `global_memory`。\n5. 本机资源占用变化巡检：结合上方「本机资源状态与任务期 Agent 占用变化估算」，简明总结任务运行期间本机 CPU、GPU 与内存（Agent RSS / 整机内存）的占用变化与是否存在异常峰值/限流；常规数值仅写入巡检结论与 `host-resource-summary.md`，不要作为日常流水提交到 `memory.propose_approval`，仅当发现持续性资源瓶颈或需要调整低功耗/并发策略的长期规律时再提议；\n6. 零过程流水账禁令：严禁提交单次任务、票号、PR、分支或 commit 的具体执行过程描述，严禁提交启动诊断/自检、状态核对、常规交付摘要或已有重复事实。若无法抽象为长期可复用的共有行为规则、ERP Skill 改进或真实记忆更新，不要调用 `memory.propose_approval`；\n7. 审计收口：完成后调用 turn.end 输出简洁审计结论（说明是否发现架构漂移、ERP 执行摩擦与 Skill 优化提案、本机 CPU/GPU/内存占用变化估算以及是否提交了高价值审批项）。记忆 Agent 独立运行，不阻塞交付，也不替主任务宣称完成。",
            closed.title, closed.task_id, outcome, summary, erp_friction_block, user_signal_block, host_resource_block, memory_agent_key
        );
        // Always enqueue into Memory Agent's Priority Inbox (`Memory` / `P2`) first.
        self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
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
        })?;
        // Memory Agent is strictly SINGLE-CONCURRENCY: if it is already running/queued,
        // keep the new item queued in its inbox so Memory Agent sees multiple items together
        // and decides whether to batch or process sequentially without spawning concurrent tasks.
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
            return Ok(None);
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
            )?;
        Ok(Some(created.snapshot.task_id))
    }

    /// Post-task Layer 1 stream memory recorder:
    /// Records completed task checkpoints into Layer 1 stream memory ONLY.
    /// Does NOT auto-enqueue routine task execution summaries into `pending.jsonl` —
    /// approval proposals must come exclusively from curated high-value Memory Agent
    /// proposals (`memory.propose_approval`: Skill supplements, missing real architecture /
    /// workflow / Ontology facts, and painful error memories).
    pub fn global_memory_index_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("memory.md")
    }

    /// Canonical `SOUL.md` path (`~/.humanagent/memory/SOUL.md`).
    pub fn soul_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("SOUL.md")
    }

    /// Canonical `USER.md` path (`~/.humanagent/memory/USER.md`).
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

    /// Cache-friendly scoped core memory loader for `turn_loop`:
    /// - CEO (or global scope): loads ONLY global `memory.md` (first 1000 bytes + progressive TOC).
    /// - Project roles (Explicit/Implicit/Subagents): loads ONLY that project's `memory.md`
    ///   (prefers `memory/projects/<pid>/memory.md`, falls back to `memory/projects/<pid>.md`).
    /// - Missing or empty files are silently skipped (no placeholder file or empty block created).
    /// - Excludes volatile reversed Layer-1 stream / pending items so KV cache prefix stays frozen.
    pub fn build_scoped_core_memory_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
    ) -> String {
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID);
        if role == ha_types::ConsoleAgentRole::Ceo || pid.is_none() {
            let candidates = [
                self.global_memory_index_path(),
                self.config.data_root.join("memory").join("global").join("memory.md"),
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
                if let Some(rendered) =
                    format_two_tier_memory_doc(&raw, &path, &format!("项目核心记忆 ({pid})"), 1000)
                {
                    return rendered;
                }
            }
        }
        String::new()
    }

    /// Loads `SOUL.md` + `USER.md` (fallback `user-preferences.md`) ONLY for user-facing roles
    /// (`Ceo` and `Explicit`). Returns `None` for `Implicit` / `Memory` / subagents, or when
    /// neither file exists / has content.
    pub fn build_explicit_persona_and_user_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
    ) -> Option<String> {
        if !matches!(
            role,
            ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
        ) {
            return None;
        }
        let soul = Self::read_capped_md(&self.soul_md_path(), 4000);
        let mut user = Self::read_capped_md(&self.user_md_path(), 4000).or_else(|| {
            let legacy = self.memory_target_file(&MemoryTargetScope::UserPreference, None);
            Self::read_capped_md(&legacy, 4000)
        });
        let proactive_path = self.config.data_root.join("memory").join("proactive-preferences.md");
        if let Some(proactive) = Self::read_capped_md(&proactive_path, 2000) {
            user = Some(match user {
                Some(existing) => format!("{existing}\n\n## Proactive & Notification Preferences\n{proactive}"),
                None => format!("## Proactive & Notification Preferences\n{proactive}"),
            });
        }
        ha_operators::context_op::build_persona_and_user_reference_message(
            soul.as_deref(),
            user.as_deref(),
        )
    }

    /// Build context prompt from:
    /// 1) Two-tier `memory.md` index (first 1000 bytes verbatim + progressive heading/link directory of remainder)
    ///    for global `memory.md` and (when scoped) `memory/projects/<projectId>.md`.
    /// 2) Active curated & stream memory entries:
    ///    - Approved memories are tagged `[已审批]`.
    ///    - Unapproved pending memories are STILL read by default, explicitly tagged `[未审批]`.
    ///    - Removed memories are completely excluded.
    pub fn build_memory_context_prompt(&self, project_id: Option<&str>) -> String {
        let mut sections = Vec::<String>::new();

        let global_idx = self.global_memory_index_path();
        if let Ok(raw) = std::fs::read_to_string(&global_idx) {
            if let Some(rendered) = format_two_tier_memory_doc(&raw, &global_idx, "全局核心记忆 (memory.md)", 1000) {
                sections.push(rendered);
            }
        }

        if let Some(pid) = project_id.filter(|s| !s.trim().is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID) {
            let proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
            if let Ok(raw) = std::fs::read_to_string(&proj_doc) {
                if let Some(rendered) = format_two_tier_memory_doc(&raw, &proj_doc, &format!("项目核心记忆 ({pid})"), 1000) {
                    sections.push(rendered);
                }
            }
        }

        let memories = self.list_active_memories(project_id);
        if !memories.is_empty() {
            let mut lines = vec!["# Memory Context (Layer 1 Stream + Curated Memories)".to_string()];
            for m in memories.iter().rev().take(24) {
                let tag = if m.approved { "[已审批]" } else { "[未审批]" };
                let scope_label = match m.scope {
                    MemoryTargetScope::UserPreference => "用户偏好",
                    MemoryTargetScope::GlobalMemory => "全局记忆",
                    MemoryTargetScope::ProjectMemory => "项目记忆",
                    MemoryTargetScope::ErpSkill => "ERP 流程与 Skill 优化",
                };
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
        for item in &items {
            let key = match item.scope {
                MemoryTargetScope::UserPreference => "用户喜好与偏好",
                MemoryTargetScope::GlobalMemory => "全局记忆",
                MemoryTargetScope::ProjectMemory => "项目记忆",
                MemoryTargetScope::ErpSkill => "ERP 流程与 Skill 优化",
            };
            if let Ok(mut v) = serde_json::to_value(item) {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "availableOperations".into(),
                        json!(ha_operators::fsm::enabled_memory_approval_operations(item)),
                    );
                }
                by_scope.entry(key).or_default().push(v);
            }
        }
        let grouped: Vec<Value> = by_scope
            .into_iter()
            .map(|(group, entries)| json!({ "group": group, "items": entries }))
            .collect();
        let items_json: Vec<Value> = items
            .into_iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        json!({ "items": items_json, "grouped": grouped })
    }

    /// Sends a user revision comment back to the Memory Agent so it re-organizes and
    /// re-submits an improved, cleanly formatted Markdown memory proposal.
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
        if !self.resolve_pending_memory(id, false) {
            return Err(crate::KernelError::Invalid(format!(
                "failed to remove pending memory {id} before revision"
            )));
        }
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
        let orig_content = entry
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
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

    /// Spawn a read-only independent `SubagentRole::Reviewer` task inside the proposal's
    /// target project to audit facts, scope, and durability against the codebase & existing memory.
    /// Auto policy: when `auto_reject == true` and Reviewer returns `REJECT`, the proposal is
    /// automatically rejected; `APPROVE` NEVER auto-approves and always waits for human confirmation.
    pub fn request_memory_independent_review(
        self: &std::sync::Arc<Self>,
        id: &str,
        auto_reject: bool,
    ) -> Result<Option<Value>, crate::KernelError> {
        let entry_opt = self
            .list_active_memories(None)
            .into_iter()
            .find(|m| {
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
        let scope_label = match entry.scope {
            MemoryTargetScope::UserPreference => "用户偏好 (user_preference)",
            MemoryTargetScope::GlobalMemory => "全局记忆 (global_memory)",
            MemoryTargetScope::ProjectMemory => "项目记忆 (project_memory)",
            MemoryTargetScope::ErpSkill => "ERP 流程与 Skill 优化 (erp_skill)",
        };
        let auto_flag = if auto_reject { "auto" } else { "manual" };
        let directive = format!(
            "[记忆提案独立审计 · 只读 Reviewer]\n\
            你是独立的只读 Reviewer，请核查下面这条待审批记忆提案（与项目显式 Agent / 隐式编排无关，严禁改代码或操作任何工单）：\n\
            - 提案 ID：{id}\n\
            - 目标项目：{pid}\n\
            - 归属：{scope_label}\n\
            - 标题：{}\n\
            - 内容：\n{}\n\n\
            请严格按四项标准执行只读核查：\n\
            1. 价值与高级抽象判定：必须属于可长期复用的高级抽象、架构不变量、边界规则、方法论或高价值防复发原则；凡是单次任务流水账、执行过程播报、票号/PR/commit/状态计数流水、或与现有记忆重复的冗余条目，一律判 REJECT；\n\
            2. 事实正确性核验：对照当前代码库与既有记忆，核对文件路径、符号、架构约束或规则是否真实存在且未过时，严禁虚构或过期结论入库；\n\
            3. 归属边界核验：特定项目实现细节不得混入全局记忆（global_memory），用户习惯偏好须归入 user_preference；\n\
            4. 严禁修改任何文件，严禁调用 ask.user / permission.request；核查完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`。\n\
            5. `summary` 第一行必须严格以以下三者之一开头：\n\
               - `VERDICT: APPROVE`（高价值、高级抽象、事实正确、归属准确，建议直接批准入库）\n\
               - `VERDICT: REVISE`（核心有价值但抽象度不够、表述夹杂流水或归属需修正，建议打回记忆 Agent 重整，并给出明确改写方向）\n\
               - `VERDICT: REJECT`（纯过程流水账、过时/虚构/重复、完全无长期价值，建议直接拒绝）\n\
               随后换行给出 2–4 句简洁、带真实代码/记忆证据的审计理由与修改建议。",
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

    /// Callback invoked when a `MemoryReview` Reviewer task finishes.
    /// Returns `true` if `snap` was a memory independent review task (handled & self-closed).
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

        let trimmed = summary_note.trim();
        let upper = trimmed.to_ascii_uppercase();
        let first_line = trimmed.lines().next().unwrap_or("").trim().to_ascii_uppercase();
        let is_reject = outcome.eq_ignore_ascii_case("failed")
            || first_line.contains("VERDICT: REJECT")
            || first_line.starts_with("REJECT")
            || (upper.contains("VERDICT: REJECT")
                && !upper.contains("VERDICT: APPROVE")
                && !upper.contains("VERDICT: REVISE"));
        let is_revise = !is_reject
            && (first_line.contains("VERDICT: REVISE")
                || first_line.starts_with("REVISE")
                || (upper.contains("VERDICT: REVISE") && !upper.contains("VERDICT: APPROVE")));

        let verdict = if is_reject {
            "reject"
        } else if is_revise {
            "revise"
        } else {
            "approve"
        };
        let status = if is_reject {
            if auto_reject {
                "auto_rejected"
            } else {
                "recommend_reject"
            }
        } else if is_revise {
            "recommend_revise"
        } else {
            // APPROVE NEVER auto-approves — always requires human confirmation.
            "recommend_approve"
        };
        let reason = if trimmed.is_empty() {
            if is_reject {
                "独立审计建议直接拒绝该提案（无长期复用价值或属流水账）。".to_string()
            } else if is_revise {
                "独立审计建议打回记忆 Agent 重新抽象与精简后再提交。".to_string()
            } else {
                "独立审计建议通过，待人工确认入库。".to_string()
            }
        } else {
            trimmed.to_string()
        };

        let auto_rejected = is_reject && auto_reject && self.resolve_pending_memory(mem_id, false);
        let advice = ha_types::MemoryReviewAdvice {
            status: status.to_string(),
            verdict: verdict.to_string(),
            reason,
            auto_rejected,
            reviewer_task_id: Some(snap.task_id.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(mem_id, advice);

        let mut close_map = BTreeMap::new();
        close_map.insert("outcome".into(), Value::String(outcome.to_string()));
        close_map.insert("summary".into(), Value::String(trimmed.to_string()));
        close_map.insert("closedBy".into(), Value::String("framework-memory-reviewer".into()));
        // `true` means the dedicated reviewer callback was recognized and consumed, not that
        // this audit journal write succeeded; the original append error stays visible.
        if let Err(e) = self
            .store
            .append(&self.store.journal_path(&snap.task_id), "task.closed", close_map)
        {
            eprintln!(
                "[ha-runtime] complete_memory_independent_review task.closed failed for {}: {e}",
                snap.task_id
            );
        }
        true
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        let entry_opt = self
            .list_active_memories(None)
            .into_iter()
            .find(|m| m.id == id);
        if let Some(ref entry) = entry_opt {
            let op = if approved {
                ha_operators::fsm::MemoryApprovalOp::HumanApprove
            } else {
                ha_operators::fsm::MemoryApprovalOp::HumanReject
            };
            if ha_operators::fsm::evaluate_memory_approval_transition(entry, op, true).is_err() {
                return false;
            }
        }
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        let kind = if approved {
            "memory.approved"
        } else {
            let is_meta_reflection = entry_opt
                .as_ref()
                .map(|e| {
                    e.is_meta_reflection
                        || e.title.starts_with("用户对记忆 Agent")
                        || e.title.starts_with("用户记忆筛选偏好")
                })
                .unwrap_or(false);
            if !is_meta_reflection {
                m.insert("trackReflection".into(), Value::Bool(true));
            }
            "memory.removed"
        };
        let mut ok = match self.store.append(&path, kind, m) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("[ha-runtime] resolve_pending_memory append failed for {id}: {e}");
                false
            }
        };
        if let Some(entry) = entry_opt {
            let marker = format!("<!-- mem:{} -->", entry.id);
            let end_tag = format!("<!-- /mem:{} -->", entry.id);
            if entry.scope == MemoryTargetScope::ErpSkill {
                // 1) Archive/clean in `~/.humanagent/memory/erp-improvements.md` (Memory directory ledger)
                let erp_ledger = self.memory_target_file(
                    &MemoryTargetScope::ErpSkill,
                    entry.project_id.as_deref(),
                );
                let skill_tag = entry
                    .target_skill
                    .as_deref()
                    .map(|s| format!("[Skill: {s}] "))
                    .unwrap_or_default();
                if approved {
                    let existing = std::fs::read_to_string(&erp_ledger).unwrap_or_default();
                    if !existing.contains(&marker) {
                        let block = format!(
                            "\n{marker}\n- [已审批] {skill_tag}{}: {}\n{end_tag}\n",
                            entry.title, entry.content
                        );
                        if let Err(e) = ha_store::write_file_atomic(
                            &erp_ledger,
                            &format!("{existing}{block}"),
                        ) {
                            eprintln!(
                                "[ha-runtime] failed to write approved ERP memory ledger {}: {e}",
                                erp_ledger.display()
                            );
                            ok = false;
                        }
                    }
                    // 2) Apply directly onto the target Skill `SKILL.md` doc(s) below
                    //    `ha_config::APPROVED_SKILL_UPDATES_MARKER` so agents immediately read it
                    //    on their next turn and OTA upgrades preserve it across restarts!
                    if let Some(ref slug) = entry.target_skill {
                        for skill_path in
                            self.erp_skill_target_files(slug, entry.project_id.as_deref())
                        {
                            let mut existing = std::fs::read_to_string(&skill_path).unwrap_or_else(|_| {
                                format!(
                                    "---\nname: {slug}\ndescription: HumanAgent ERP workflow & Skill rules curated by Memory Agent.\n---\n\n# {slug}\n"
                                )
                            });
                            if !existing.contains(&marker) {
                                if !existing.contains(ha_config::APPROVED_SKILL_UPDATES_MARKER) {
                                    existing = format!(
                                        "{}\n\n{}\n\n## 已审批 ERP 流程演进规则（由记忆 Agent 沉淀）\n",
                                        existing.trim_end(),
                                        ha_config::APPROVED_SKILL_UPDATES_MARKER
                                    );
                                }
                                let block = format!(
                                    "\n{marker}\n### {}\n\n{}\n{end_tag}\n",
                                    entry.title, entry.content
                                );
                                if let Err(e) = ha_store::write_file_atomic(
                                    &skill_path,
                                    &format!("{}{block}", existing.trim_end()),
                                ) {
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
                        clean_paths
                            .extend(self.erp_skill_target_files(slug, entry.project_id.as_deref()));
                    }
                    for p in clean_paths {
                        if let Ok(existing) = std::fs::read_to_string(&p) {
                            if let (Some(s), Some(e)) =
                                (existing.find(&marker), existing.find(&end_tag))
                            {
                                let mut cleaned = String::new();
                                cleaned.push_str(&existing[..s]);
                                cleaned.push_str(&existing[e + end_tag.len()..]);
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
            } else {
                let target = PathBuf::from(&entry.target_file);
                if approved {
                    let existing = std::fs::read_to_string(&target).unwrap_or_default();
                    if !existing.contains(&marker) {
                        let block = format!(
                            "\n{marker}\n- [已审批] {}: {}\n{end_tag}\n",
                            entry.title, entry.content
                        );
                        if let Err(e) = ha_store::write_file_atomic(&target, &format!("{existing}{block}")) {
                            eprintln!("[ha-runtime] failed to write approved memory {}: {e}", target.display());
                            ok = false;
                        }
                    }
                } else if let Ok(existing) = std::fs::read_to_string(&target) {
                    if let (Some(s), Some(e)) = (existing.find(&marker), existing.find(&end_tag)) {
                        let mut cleaned = String::new();
                        cleaned.push_str(&existing[..s]);
                        cleaned.push_str(&existing[e + end_tag.len()..]);
                        if let Err(err) = ha_store::write_file_atomic(&target, &cleaned) {
                            eprintln!("[ha-runtime] failed to clean removed memory {}: {err}", target.display());
                            ok = false;
                        }
                    }
                }
            }
        }
        ok
    }

    /// Schedule a debounced post-rejection habit reflection so that once the user finishes
    /// rejecting a batch of memory proposals (and stops clicking / leaves), the Memory Agent
    /// analyzes WHY they were rejected and proposes an abstracted `user_preference` rule.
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
                // The background timer does not consume the task ID; the curation owner records
                // real enqueue and watermark failures.
                rt.trigger_rejection_habit_reflection();
            }
        });
    }

}
