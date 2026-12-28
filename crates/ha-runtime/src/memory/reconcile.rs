use super::*;
use crate::bugs::BugCreateChipInput;
use crate::CreateTrustLevel;
use ha_operators::memory_lifecycle_op::{
    extract_embedded_json_object, fold_reconcile_journal, is_supported_ontology_rule_ext,
    matches_reconcile_scope, normalize_reconcile_severity, normalize_reconcile_suggestion,
};
use ha_types::{BugKind, MemoryReconcileConflict, MemoryReconcileRun};

/// Resolves `(run_id, scope)` for a `MemoryReconcile` dispatch purpose.
///
/// New dispatches carry `reconcile_scope` and a colon-free `target_id` (the run id). Legacy
/// journal entries encoded the scope as a `<run_id>:global|<project_id>` suffix, so a missing
/// typed field falls back to one explicit legacy parse. This is the single compatibility point.
fn resolve_reconcile_target(d: &ha_types::DispatchPurpose) -> Option<(String, Option<String>)> {
    let raw = d.target_id.as_deref().map(str::trim)?;
    if raw.is_empty() {
        return None;
    }
    if let Some(scope) = d.reconcile_scope.as_ref() {
        return Some((
            raw.to_string(),
            match scope {
                ha_types::ReconcileScope::Global => None,
                ha_types::ReconcileScope::Project(pid) => Some(pid.clone()),
            },
        ));
    }
    let (run_id, scope_tag) = raw.split_once(':')?;
    let run_id = run_id.trim();
    if run_id.is_empty() {
        return None;
    }
    let scope_tag = scope_tag.trim();
    let proj = (!scope_tag.is_empty() && scope_tag != "global").then(|| scope_tag.to_string());
    Some((run_id.to_string(), proj))
}

impl KernelRuntime {
    fn reconcile_journal_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("reconcile.jsonl")
    }

    fn replay_reconcile_state(&self) -> (Vec<MemoryReconcileRun>, Vec<MemoryReconcileConflict>) {
        fold_reconcile_journal(self.store.replay(&self.reconcile_journal_path()))
    }

    pub fn list_memory_reconcile_state(&self, project_id: Option<&str>) -> Value {
        let (runs, conflicts) = self.replay_reconcile_state();
        let latest_run = runs
            .into_iter()
            .rev()
            .find(|r| matches_reconcile_scope(r.project_id.as_deref(), project_id));
        let mut scoped_conflicts: Vec<MemoryReconcileConflict> = conflicts
            .into_iter()
            .filter(|c| matches_reconcile_scope(c.project_id.as_deref(), project_id))
            .collect();
        scoped_conflicts.sort_by(|a, b| {
            let a_open = ha_operators::fsm::MemoryConflictState::parse_str(&a.status)
                == ha_operators::fsm::MemoryConflictState::Open;
            let b_open = ha_operators::fsm::MemoryConflictState::parse_str(&b.status)
                == ha_operators::fsm::MemoryConflictState::Open;
            b_open
                .cmp(&a_open)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        let open_count = scoped_conflicts
            .iter()
            .filter(|c| {
                ha_operators::fsm::MemoryConflictState::parse_str(&c.status)
                    == ha_operators::fsm::MemoryConflictState::Open
            })
            .count();
        json!({
            "ok": true,
            "projectId": project_id,
            "latestRun": latest_run,
            "openCount": open_count,
            "conflicts": scoped_conflicts,
        })
    }

    fn collect_ontology_and_ingested_rules(&self, project_id: Option<&str>) -> (usize, String) {
        let mut sections: Vec<String> = Vec::new();
        let mut count: usize = 0;

        let approved: Vec<MemoryEntry> = self
            .list_active_memories(project_id)
            .into_iter()
            .filter(|m| m.approved && m.status == MemoryApprovalStatus::Approved)
            .filter(|m| {
                if let Some(pid) = project_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
                {
                    m.project_id.as_deref() == Some(pid)
                        && m.scope == MemoryTargetScope::ProjectMemory
                } else {
                    m.scope != MemoryTargetScope::ProjectMemory
                }
            })
            .collect();

        if !approved.is_empty() {
            let mut lines = vec!["## 已入库记忆规则（Approved Memory）".to_string()];
            for m in approved.iter().take(40) {
                count += 1;
                let clipped: String = m.content.chars().take(600).collect();
                lines.push(format!(
                    "- [memoryId: {}] 标题：{}\n  内容：{}",
                    m.id,
                    m.title.trim(),
                    clipped.replace('\n', "\n  ")
                ));
            }
            sections.push(lines.join("\n"));
        }

        let ont_dirs: Vec<PathBuf> = if let Some(pid) = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
        {
            vec![
                self.config.data_root.join("ontology").join("projects").join(pid),
                self.config.data_root.join("memory").join("projects").join(pid),
            ]
        } else {
            vec![
                self.config.data_root.join("ontology").join("global"),
                self.config.data_root.join("ontology"),
                self.config.data_root.join("memory").join("global"),
            ]
        };
        let mut seen_files = HashSet::new();
        for dir in ont_dirs {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
                    if !is_supported_ontology_rule_ext(ext) || !seen_files.insert(p.clone()) {
                        continue;
                    }
                    if let Ok(raw) = std::fs::read_to_string(&p) {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        count += 1;
                        let clipped: String = trimmed.chars().take(2400).collect();
                        sections.push(format!(
                            "## Ontology / 记忆文件：{}\n{}",
                            p.display(),
                            clipped
                        ));
                    }
                }
            }
        }

        if let Some(pid) = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
        {
            if let Some(cwd) = self.find_project_cwd(pid) {
                let agents_md = PathBuf::from(&cwd).join("AGENTS.md");
                if agents_md.is_file() {
                    if let Ok(raw) = std::fs::read_to_string(&agents_md) {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() {
                            count += 1;
                            let clipped: String = trimmed.chars().take(2400).collect();
                            sections.push(format!(
                                "## 项目规则文件：{}\n{}",
                                agents_md.display(),
                                clipped
                            ));
                        }
                    }
                }
            }
        }

        (count, sections.join("\n\n"))
    }

    pub fn start_memory_reconcile(
        self: &std::sync::Arc<Self>,
        project_id: Option<&str>,
    ) -> Result<Value, crate::KernelError> {
        let clean_pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
            .map(|s| s.to_string());
        let effective_pid = clean_pid
            .clone()
            .unwrap_or_else(|| DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let cwd = self.find_project_cwd(&effective_pid);

        let (rule_count, rules_blob) =
            self.collect_ontology_and_ingested_rules(clean_pid.as_deref());
        let run_id = format!("mrec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let scope_tag = clean_pid.as_deref().unwrap_or("global");

        let directive = format!(
            "[记忆核对 · Ontology 与现状一致性核查]\n            你是当前作用域（{scope_tag}）的独立核对 Reviewer。请逐条核对以下已入库的 Ontology 与记忆规则，检查它们与当前代码库/运行现状是否存在冲突、漂移或违背。\n\n            已采集待核对来源（共 {rule_count} 项）：\n            {}\n\n            核对要求：\n            1. 亲自使用 `read_file` / `code.search` / `exec_command` 核验每条关键规则对应的真实代码实现、配置或文件路径，禁止凭印象猜测。\n            2. 仅列出真正存在冲突的条目（代码违背了有效规则，或代码已演进但旧规则/记忆已过时）；完全一致的条目无需列出。\n            3. 每条冲突必须判断初步建议：`fix_code`（规则仍正确，代码实现有缺陷，建议修代码报 Bug）或 `update_memory`（代码现状合理/已演进，旧记忆规则过时，建议修记忆规则）。\n            4. 不要直接修改业务代码，也不要调用 ask.user / permission.request。\n            5. 核对完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`，`summary` 必须包含一个严格可解析的 ```json 代码块，格式如下：\n            ```json\n            {{\n              \"checkedCount\": 5,\n              \"summary\": \"一句话总结本次核对结果\",\n              \"conflicts\": [\n                {{\n                  \"memoryId\": \"对应记忆ID，若来源为文件则留空字符串\",\n                  \"ruleSource\": \"规则来源（记忆标题或文件路径）\",\n                  \"ruleSummary\": \"已入库记忆/Ontology 的要求\",\n                  \"realitySummary\": \"当前代码/现状事实（带 file:line 证据）\",\n                  \"severity\": \"high\",\n                  \"suggestion\": \"fix_code\"\n                }}\n              ]\n            }}\n            ```",
            if rules_blob.is_empty() {
                "（当前作用域暂未发现已入库记忆或独立 ontology 文件，请核查工作区 AGENTS.md 或近期规则文档与代码现状）".to_string()
            } else {
                rules_blob
            }
        );

        let reviewer_key = ha_types::reviewer_agent_for_project(&effective_pid);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[记忆核对] Ontology 与现状核查（{scope_tag}）"),
                directive,
                workspace_cwd: cwd,
                project_id: Some(effective_pid.clone()),
                agent_key: Some(reviewer_key.clone()),
                initial_owner: Some(reviewer_key),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::MemoryReconcile,
                    source_task_id: None,
                    target_id: Some(run_id.clone()),
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: Some(
                        clean_pid
                            .clone()
                            .map_or(ha_types::ReconcileScope::Global, ha_types::ReconcileScope::Project),
                    ),
                }),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;

        let run = MemoryReconcileRun {
            run_id: run_id.clone(),
            project_id: clean_pid.clone(),
            status: ha_operators::fsm::MemoryReconcileRunState::Running
                .as_str()
                .to_string(),
            reviewer_task_id: Some(created.snapshot.task_id.clone()),
            summary: format!("已派发独立核对任务，正在比对 {rule_count} 项已入库规则与现状..."),
            checked_count: rule_count,
            conflict_count: 0,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
        };
        if let Value::Object(map) = json!(run) {
            let bmap: BTreeMap<String, Value> = map.into_iter().collect();
            self.store
                .append(&self.reconcile_journal_path(), "reconcile.started", bmap)?;
        }
        self.broadcast_update(
            "memory.reconcile.started",
            json!({ "runId": run_id, "projectId": clean_pid }),
        );
        Ok(json!({
            "ok": true,
            "run": run,
        }))
    }

    pub(crate) fn complete_memory_reconcile(
        &self,
        snap: &ha_types::TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some((run_id, proj_opt)) = snap
            .dispatch_purpose
            .as_ref()
            .filter(|d| d.kind == ha_types::DispatchPurposeKind::MemoryReconcile)
            .and_then(resolve_reconcile_target)
        else {
            return false;
        };

        let now = chrono::Utc::now().to_rfc3339();
        let mut conflicts: Vec<MemoryReconcileConflict> = Vec::new();
        let mut checked_count: usize = 0;
        let mut final_summary = summary_note.trim().to_string();

        if let Some(parsed) = extract_embedded_json_object(summary_note) {
            if let Some(n) = parsed.get("checkedCount").and_then(|v| v.as_u64()) {
                checked_count = n as usize;
            }
            if let Some(s) = parsed
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                final_summary = s.to_string();
            }
            if let Some(arr) = parsed.get("conflicts").and_then(|v| v.as_array()) {
                for item in arr {
                    let rule_source = item
                        .get("ruleSource")
                        .and_then(|v| v.as_str())
                        .unwrap_or("已入库规则")
                        .trim()
                        .to_string();
                    let rule_summary = item
                        .get("ruleSummary")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let reality_summary = item
                        .get("realitySummary")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if rule_summary.is_empty() && reality_summary.is_empty() {
                        continue;
                    }
                    let mem_id = item
                        .get("memoryId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                    let severity = normalize_reconcile_severity(
                        item.get("severity").and_then(|v| v.as_str()).unwrap_or("medium"),
                    )
                    .canonical_severity
                    .to_string();
                    let suggestion = normalize_reconcile_suggestion(
                        item.get("suggestion")
                            .and_then(|v| v.as_str())
                            .unwrap_or("uncertain"),
                    )
                    .to_string();
                    conflicts.push(MemoryReconcileConflict {
                        id: format!("mrc-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                        run_id: Some(run_id.to_string()),
                        project_id: proj_opt.clone(),
                        memory_id: mem_id,
                        rule_source,
                        rule_summary,
                        reality_summary,
                        severity,
                        suggestion,
                        status: ha_operators::fsm::MemoryConflictState::Open
                            .as_str()
                            .to_string(),
                        resolution_note: None,
                        linked_bug_id: None,
                        linked_task_id: None,
                        created_at: now.clone(),
                        resolved_at: None,
                    });
                }
            }
        }

        let run_op = if outcome.eq_ignore_ascii_case("failed") {
            ha_operators::fsm::MemoryReconcileRunOp::Fail
        } else {
            ha_operators::fsm::MemoryReconcileRunOp::Complete
        };
        let status = ha_operators::fsm::evaluate_memory_reconcile_run_transition(
            ha_operators::fsm::MemoryReconcileRunState::Running,
            run_op,
        )
        .map(|st| st.as_str())
        .unwrap_or("failed");
        if final_summary.is_empty() {
            final_summary = if conflicts.is_empty() {
                "核对完成：已入库 Ontology 与当前代码现状一致，未发现冲突。".to_string()
            } else {
                format!(
                    "核对完成：发现 {} 处 Ontology 与现状冲突，待人工裁决。",
                    conflicts.len()
                )
            };
        }

        let mut m = BTreeMap::new();
        m.insert("runId".into(), Value::String(run_id.to_string()));
        m.insert("status".into(), Value::String(status.to_string()));
        m.insert("summary".into(), Value::String(final_summary));
        m.insert("checkedCount".into(), json!(checked_count));
        m.insert("conflictCount".into(), json!(conflicts.len()));
        m.insert("conflicts".into(), json!(conflicts));
        m.insert("finishedAt".into(), Value::String(now));
        if let Err(err) = self
            .store
            .append(&self.reconcile_journal_path(), "reconcile.completed", m)
        {
            eprintln!(
                "[ha-runtime][memory] failed to append reconcile.completed for {run_id}: {err}"
            );
        }

        let mut close_map = BTreeMap::new();
        close_map.insert("outcome".into(), Value::String(outcome.to_string()));
        close_map.insert("summary".into(), Value::String(summary_note.trim().to_string()));
        close_map.insert(
            "closedBy".into(),
            Value::String("framework-memory-reconciler".into()),
        );
        if let Err(err) = self
            .store
            .append(&self.store.journal_path(&snap.task_id), "task.closed", close_map)
        {
            eprintln!(
                "[ha-runtime][memory] failed to append task.closed for reconcile {} ({run_id}): {err}",
                snap.task_id
            );
        }
        self.broadcast_update(
            "memory.reconcile.completed",
            json!({
                "runId": run_id,
                "projectId": proj_opt,
                "conflictCount": conflicts.len(),
            }),
        );
        true
    }

    pub fn resolve_memory_reconcile_conflict(
        self: &std::sync::Arc<Self>,
        conflict_id: &str,
        action: &str,
        note: Option<&str>,
    ) -> Result<Option<Value>, crate::KernelError> {
        let (_, conflicts) = self.replay_reconcile_state();
        let Some(conflict) = conflicts.into_iter().find(|c| c.id == conflict_id) else {
            return Ok(None);
        };
        let note_clean = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let pid = conflict
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let now = chrono::Utc::now().to_rfc3339();

        let conflict_op = ha_operators::fsm::parse_memory_conflict_op(action)
            .map_err(crate::KernelError::Invalid)?;
        let cur_state = ha_operators::fsm::MemoryConflictState::parse_str(&conflict.status);
        let next_state =
            ha_operators::fsm::evaluate_memory_conflict_transition(cur_state, conflict_op)
                .map_err(crate::KernelError::Invalid)?;

        let (new_status, linked_bug_id, linked_task_id) = match conflict_op {
            ha_operators::fsm::MemoryConflictOp::FixCode => {
                let sev = normalize_reconcile_severity(&conflict.severity).bug_priority_code;
                let title = format!(
                    "[Ontology 核对冲突] {}（{}）",
                    conflict.rule_source.chars().take(60).collect::<String>(),
                    conflict.id
                );
                let mut desc = format!(
                    "记忆核对发现代码现状与已入库 Ontology/记忆规则存在冲突，用户已裁决【修代码报 Bug】：\n\n                    - 冲突 ID：{}\n                    - 规则来源：{}\n                    - 已入库规则要求：{}\n                    - 当前代码/现状事实：{}",
                    conflict.id,
                    conflict.rule_source,
                    conflict.rule_summary,
                    conflict.reality_summary
                );
                if let Some(ref n) = note_clean {
                    desc.push_str(&format!("\n- 用户裁决备注：{n}"));
                }
                let bug = self.create_bug(BugCreateChipInput {
                    project_id: Some(&pid),
                    kind: BugKind::Bug,
                    title: &title,
                    description: &desc,
                    severity: Some(sev),
                    source: Some("memory_reconcile"),
                    tags: vec!["ontology-conflict".to_string()],
                    evidence: vec![conflict.reality_summary.clone()],
                    created_by: "user",
                })?;
                (next_state.as_str().to_string(), Some(bug.bug_id), None)
            }
            ha_operators::fsm::MemoryConflictOp::UpdateMemory => {
                let memory_agent =
                    ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Memory);
                let cwd = self.find_project_cwd(&pid);
                let mut directive = format!(
                    "[记忆规则修订 · 用户裁决更新 Ontology/记忆]\n                    记忆核对发现已入库规则与当前现状存在冲突，用户已裁决【修记忆规则】（以当前代码/现状为准）：\n\n                    - 冲突 ID：{}\n                    - 关联记忆 ID：{}\n                    - 规则来源：{}\n                    - 原规则描述：{}\n                    - 当前代码/现状事实：{}\n",
                    conflict.id,
                    conflict.memory_id.as_deref().unwrap_or("无（文件来源）"),
                    conflict.rule_source,
                    conflict.rule_summary,
                    conflict.reality_summary
                );
                if let Some(ref n) = note_clean {
                    directive.push_str(&format!("- 用户裁决意见：{n}\n"));
                }
                directive.push_str(
                    "\n请执行：\n                    1. 核实冲突涉及的当前代码现状与原 Ontology/记忆条目；\n                    2. 更新对应 Ontology 文档或通过 `memory.propose_approval` 提交修订后的最新规则提案（注明替代旧规则）；\n                    3. 完成后调用 `turn.end(outcome=\"succeeded\", summary=\"...\")` 汇报修订结果。",
                );
                let created = self.create_task(
                    crate::TaskCreateInput {
                        title: format!(
                            "[修记忆规则] {}",
                            conflict.rule_source.chars().take(48).collect::<String>()
                        ),
                        directive,
                        workspace_cwd: cwd,
                        project_id: Some(pid.clone()),
                        agent_key: Some(memory_agent.clone()),
                        initial_owner: Some(memory_agent),
                        creator_id: Some("user".to_string()),
                        task_kind: Some(ha_types::TaskKind::Search),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                (
                    next_state.as_str().to_string(),
                    None,
                    Some(created.snapshot.task_id),
                )
            }
            ha_operators::fsm::MemoryConflictOp::Dismiss => {
                (next_state.as_str().to_string(), None, None)
            }
        };

        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(conflict_id.to_string()));
        m.insert("status".into(), Value::String(new_status.clone()));
        if let Some(ref n) = note_clean {
            m.insert("resolutionNote".into(), Value::String(n.clone()));
        }
        if let Some(ref bid) = linked_bug_id {
            m.insert("linkedBugId".into(), Value::String(bid.clone()));
        }
        if let Some(ref tid) = linked_task_id {
            m.insert("linkedTaskId".into(), Value::String(tid.clone()));
        }
        m.insert("resolvedAt".into(), Value::String(now.clone()));
        self.store
            .append(&self.reconcile_journal_path(), "reconcile.resolved", m)?;
        self.broadcast_update(
            "memory.reconcile.resolved",
            json!({
                "id": conflict_id,
                "status": new_status,
                "linkedBugId": linked_bug_id,
                "linkedTaskId": linked_task_id,
            }),
        );
        Ok(Some(json!({
            "ok": true,
            "id": conflict_id,
            "status": new_status,
            "linkedBugId": linked_bug_id,
            "linkedTaskId": linked_task_id,
            "resolvedAt": now,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_reconcile_target;
    use ha_types::{DispatchPurpose, DispatchPurposeKind, ReconcileScope};

    fn purpose(target_id: Option<&str>, reconcile_scope: Option<ReconcileScope>) -> DispatchPurpose {
        DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReconcile,
            source_task_id: None,
            target_id: target_id.map(str::to_string),
            scope_ids: Vec::new(),
            memory_review_trigger: None,
            reconcile_scope,
        }
    }

    #[test]
    fn legacy_reconcile_scope_suffix_is_parsed() {
        assert_eq!(
            resolve_reconcile_target(&purpose(Some("mrec-abc:global"), None)),
            Some(("mrec-abc".to_string(), None))
        );
        assert_eq!(
            resolve_reconcile_target(&purpose(Some("mrec-abc:proj-x"), None)),
            Some(("mrec-abc".to_string(), Some("proj-x".to_string())))
        );
    }

    #[test]
    fn typed_reconcile_scope_wins_over_target_id() {
        assert_eq!(
            resolve_reconcile_target(&purpose(
                Some("mrec-abc"),
                Some(ReconcileScope::Project("proj-x".into()))
            )),
            Some(("mrec-abc".to_string(), Some("proj-x".to_string())))
        );
        assert_eq!(
            resolve_reconcile_target(&purpose(Some("mrec-abc"), Some(ReconcileScope::Global))),
            Some(("mrec-abc".to_string(), None))
        );
        assert_eq!(resolve_reconcile_target(&purpose(Some(""), None)), None);
        assert_eq!(resolve_reconcile_target(&purpose(None, None)), None);
    }
}
