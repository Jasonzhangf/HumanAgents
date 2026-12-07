use crate::KernelRuntime;
use ha_types::{BugKind, BugRecord, BugStatus, KernelError, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

impl KernelRuntime {
    fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    fn list_bugs_raw(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let entries = self.store.replay(&self.bugs_journal_path());
        ha_operators::bug_op::fold_bug_journal(entries, project_id, kind, include_closed)
    }

    fn next_bug_id(&self, project_id: &str, kind: &BugKind) -> String {
        let existing = self.list_bugs_raw(None, None, true);
        ha_operators::bug_op::next_bug_id(&existing, project_id, kind)
    }

    pub fn list_bugs(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let mut bugs = self.list_bugs_raw(project_id, kind, include_closed);
        // Reconcile orphaned `in_progress` bugs: only report `in_progress` when an active
        // Ticket or live Task is actually handling the bug; otherwise fall back to `open`/`reopened`.
        let has_any_in_progress = bugs.iter().any(|b| b.status == BugStatus::InProgress);
        if has_any_in_progress {
            let live_tasks: Vec<_> = self
                .list_tasks(None)
                .into_iter()
                .filter(|t| {
                    matches!(
                        t.snapshot.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Waiting
                            | ha_types::TaskStatus::Blocked
                    )
                })
                .collect();
            let live_task_ids: std::collections::HashSet<String> = live_tasks
                .iter()
                .map(|t| t.snapshot.task_id.clone())
                .collect();
            let mut active_ticket_ids: std::collections::HashSet<String> = live_tasks
                .iter()
                .filter_map(|t| t.snapshot.ticket_id.clone())
                .collect();
            for tkt in self.list_structured_tickets(None) {
                let is_open_tkt = matches!(
                    tkt.status,
                    ha_types::TicketStatus::Open
                        | ha_types::TicketStatus::Triaged
                        | ha_types::TicketStatus::InProgress
                );
                if is_open_tkt {
                    let has_live_linked_task = tkt
                        .linked_task_id
                        .as_deref()
                        .map(|tid| live_task_ids.contains(tid))
                        .unwrap_or(false);
                    if has_live_linked_task {
                        active_ticket_ids.insert(tkt.ticket_id);
                    }
                }
            }
            let live_task_texts: Vec<String> = live_tasks
                .iter()
                .map(|t| format!("{} {}", t.snapshot.title, t.snapshot.directive).to_lowercase())
                .collect();
            for b in &mut bugs {
                if b.status == BugStatus::InProgress {
                    let has_active_ticket = b
                        .linked_ticket_ids
                        .iter()
                        .any(|tid| active_ticket_ids.contains(tid));
                    let needle = b.bug_id.to_lowercase();
                    let has_live_task = live_task_texts.iter().any(|txt| txt.contains(&needle));
                    if !has_active_ticket && !has_live_task {
                        let has_resolution = b
                            .resolution
                            .as_deref()
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false);
                        b.status = if has_resolution {
                            BugStatus::Resolved
                        } else if b.reopen_count > 0 {
                            BugStatus::Reopened
                        } else {
                            BugStatus::Open
                        };
                    }
                }
            }
        }
        bugs
    }

    pub fn get_bug(&self, bug_id: &str) -> Option<BugRecord> {
        let needle = bug_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.list_bugs(None, None, true)
            .into_iter()
            .find(|b| b.bug_id.eq_ignore_ascii_case(needle))
    }

    pub fn search_bugs(
        &self,
        project_id: Option<&str>,
        query: &str,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let all = self.list_bugs(project_id, kind, include_closed);
        ha_operators::bug_op::search_bugs_scored(all, query)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_bug(
        &self,
        project_id: Option<&str>,
        kind: BugKind,
        title: &str,
        description: &str,
        severity: Option<&str>,
        source: Option<&str>,
        tags: Vec<String>,
        evidence: Vec<String>,
        created_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let title_trimmed = title.trim();
        let desc_trimmed = description.trim();
        if title_trimmed.is_empty() {
            return Err(KernelError::Invalid("title is required for bug.create".into()));
        }
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        if !ha_types::is_global_project(&pid) && !self.project_exists(&pid) {
            return Err(KernelError::Invalid(format!(
                "目标项目不存在：{pid}，无法创建 Bug/Feature"
            )));
        }
        let alloc_lock = self.bugs_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&alloc_lock, || -> Result<BugRecord, KernelError> {
            let norm_title = title_trimmed.to_lowercase();
            if let Some(dup) = self
                .list_bugs(Some(&pid), None, false)
                .into_iter()
                .find(|b| b.title.trim().to_lowercase() == norm_title)
            {
                return Err(KernelError::Invalid(format!(
                    "防重复建单：项目「{pid}」已存在相同标题的活跃记录（{}：「{}」）。请使用 bug.update 补充证据并复用该 ID。",
                    dup.bug_id, dup.title
                )));
            }
            let bug_id = self.next_bug_id(&pid, &kind);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let rec = BugRecord {
                bug_id: bug_id.clone(),
                project_id: pid,
                kind,
                title: title_trimmed.to_string(),
                description: if desc_trimmed.is_empty() {
                    title_trimmed.to_string()
                } else {
                    desc_trimmed.to_string()
                },
                status: BugStatus::Open,
                severity: severity
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase()),
                source: source
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("agent")
                    .to_string(),
                reopen_count: 0,
                tags: tags
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                evidence: evidence
                    .into_iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                linked_ticket_ids: Vec::new(),
                resolution: None,
                created_by: created_by.to_string(),
                created_at: now.clone(),
                updated_at: now,
            };
            let obj = serde_json::to_value(&rec)?;
            let data: BTreeMap<String, Value> = obj
                .as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default();
            self.store
                .append(&self.bugs_journal_path(), "bug.created", data)?;
            Ok(rec)
        })?;
        self.broadcast_update("bug.created", json!({ "bug": rec }));
        Ok(rec)
    }

    pub fn reopen_bug(
        &self,
        bug_id: &str,
        reason: &str,
        evidence: Option<&str>,
        source: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        // State-machine law: `bug.reopened` is ONLY legal from a terminal state (Resolved/Closed).
        // Calling reopen on an already-active bug (Open/InProgress/Reopened) must NOT emit a
        // duplicate `bug.reopened` event or inflate `reopen_count`; record as a note instead.
        if !existing.status.is_closed_like() {
            return self.update_bug(
                &existing.bug_id,
                None,
                Some(reason),
                evidence,
                None,
                None,
                updated_by,
            );
        }
        let mut data = BTreeMap::new();
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        data.insert("reason".into(), Value::String(reason.trim().to_string()));
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("evidence".into(), Value::String(ev.to_string()));
        }
        if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("source".into(), Value::String(src.to_string()));
        }
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store
            .append(&self.bugs_journal_path(), "bug.reopened", data)?;
        let updated = self.get_bug(&existing.bug_id).unwrap_or(existing);
        self.broadcast_update("bug.reopened", json!({ "bug": updated }));
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_bug(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        let mut data = BTreeMap::new();
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        if let Some(st) = status {
            data.insert("status".into(), json!(st));
        }
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("note".into(), Value::String(n.to_string()));
        }
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("evidence".into(), Value::String(ev.to_string()));
        }
        if let Some(res) = resolution.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("resolution".into(), Value::String(res.to_string()));
        }
        if let Some(tid) = linked_ticket_id.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("linkedTicketId".into(), Value::String(tid.to_string()));
        }
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store
            .append(&self.bugs_journal_path(), "bug.updated", data)?;
        let updated = self.get_bug(&existing.bug_id).unwrap_or(existing);
        self.broadcast_update("bug.updated", json!({ "bug": updated }));
        Ok(updated)
    }

    /// Build a compact structured truth block from `bug_ids` to inject into a dispatched Ticket
    /// so agents pass `bugIds` instead of duplicating verbose problem prose.
    pub fn format_bugs_context_for_ticket(&self, bug_ids: &[String]) -> String {
        if bug_ids.is_empty() {
            return String::new();
        }
        let all = self.list_bugs(None, None, true);
        let matched: Vec<BugRecord> = bug_ids
            .iter()
            .filter_map(|bid| all.iter().find(|b| b.bug_id.eq_ignore_ascii_case(bid.trim())).cloned())
            .collect();
        ha_operators::bug_op::format_bugs_context(&matched)
    }

    /// Dispatch 1..N bugs from the Bug Center to their owning project's Explicit Agent.
    /// Creates an independent canonical Ticket per bug (auto-linking and marking `in_progress`),
    /// waking `<projectId>:explicit` to assign each bug to an independent Implicit Agent concurrently.
    pub fn dispatch_bugs_to_explicit(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
    ) -> Result<Value, KernelError> {
        let mut unique_ids: Vec<String> = Vec::new();
        for raw in bug_ids {
            let clean = raw.trim().to_string();
            if !clean.is_empty() && !unique_ids.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
                unique_ids.push(clean);
            }
        }
        if unique_ids.is_empty() {
            return Err(KernelError::Invalid("bugIds must not be empty".into()));
        }

        let mut dispatched = Vec::new();
        let mut errors = Vec::new();
        let batch_hint = if unique_ids.len() > 1 {
            format!("（本次批量共派发 {} 个独立 Bug/需求，请为每个单据分别分配独立的隐式 Agent 并发处理，避免串行阻塞）", unique_ids.len())
        } else {
            "（若当前已有其他并发 Bug/需求在处理中，请为其分配独立的隐式 Agent 并发推进，避免相互阻塞）".to_string()
        };

        for bid in &unique_ids {
            let Some(bug) = self.get_bug(bid) else {
                errors.push(json!({ "bugId": bid, "error": format!("未找到 Bug：{bid}") }));
                continue;
            };
            if matches!(bug.status, BugStatus::Closed | BugStatus::Resolved) {
                errors.push(json!({ "bugId": bug.bug_id, "error": "该单据已关闭/解决，请先重新打开后再派发" }));
                continue;
            }
            let target_proj = bug.project_id.clone();
            let explicit_key = ha_types::default_explicit_agent_for_project(&target_proj);
            let kind_str = if bug.kind == BugKind::Feature {
                "feature"
            } else {
                "bug"
            };
            let ticket_title = format!("[{}] {}", bug.bug_id, bug.title);
            let ticket_desc = format!(
                "来自 Bug 中心人工派发处理（{}）。{}\n\n要求：\n1. 请作为项目显式 Agent 立即接单，独立派发给一个空闲或新建的隐式 Agent 执行根因修复与真实入口验证；\n2. 完成后调用 bug.update 更新状态并关闭本 Ticket。\n\n原始描述：\n{}",
                actor,
                batch_hint,
                bug.description
            );
            match self.create_structured_ticket_with_bugs(
                &target_proj,
                kind_str,
                &ticket_title,
                &ticket_desc,
                Some(&explicit_key),
                actor,
                None,
                &[bug.bug_id.clone()],
            ) {
                Ok(tkt) => {
                    dispatched.push(json!({
                        "bugId": bug.bug_id,
                        "ticketId": tkt.ticket_id,
                        "projectId": target_proj,
                        "explicitAgent": explicit_key,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "bugId": bug.bug_id, "error": e.to_string() }));
                }
            }
        }

        Ok(json!({
            "ok": !dispatched.is_empty(),
            "dispatchedCount": dispatched.len(),
            "errorCount": errors.len(),
            "dispatched": dispatched,
            "errors": errors,
        }))
    }

    /// Launches an independent read-only Deep Audit Agent (`<projectId>:auditor`, `[subagents.auditor]`)
    /// to audit whether a closed/resolved Bug's fix and evidence actually hold in the codebase.
    pub fn create_bug_review_task(
        self: &std::sync::Arc<Self>,
        bug_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let bug = self
            .list_bugs(None, None, true)
            .into_iter()
            .find(|b| b.bug_id == bug_id.trim())
            .ok_or_else(|| {
                ha_types::KernelError::Invalid(format!("未找到 Bug 记录：{bug_id}"))
            })?;
        let target_proj = bug.project_id.clone();
        let auditor_key = format!("{target_proj}:auditor");
        let cwd = self.find_project_cwd(&target_proj);
        let focus_line = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n- 用户重点关注：{s}"))
            .unwrap_or_default();
        let evidence_block = if bug.evidence.is_empty() {
            "（无）".to_string()
        } else {
            bug.evidence
                .iter()
                .rev()
                .take(5)
                .map(|e| format!("  - {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let tickets_line = if bug.linked_ticket_ids.is_empty() {
            "（无）".to_string()
        } else {
            bug.linked_ticket_ids.join(", ")
        };
        let directive = format!(
            "[Bug 深度审计 · 只读 Auditor]\n请作为独立只读深度审计 Agent（Auditor），对照当前仓库真实源码与提交历史，深度审计以下已解决/已关闭 Bug 的修复效果与真实闭合情况（严禁修改代码或工单）：\n- Bug ID：{}\n- 标题：{}\n- 当前状态：{:?}\n- 关联 Ticket：{}\n- 结案说明：{}\n- 原始描述：\n{}\n- 最近证据记录：\n{}{}\n\n深度审计要求：\n1. 使用内置 `code.search` / `code.symbols` / `read_file` 或只读 `git log` / `git show` 核实源码中该缺陷是否已从根因真正修复（或确已过时不存在），绝不盲信结案说明。\n2. 核查是否存在遗漏入口、旁路补丁、未合入主干、回归风险或未验证的问题。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")`：审计通过则明确写明「审计通过，无需打回，可保持关闭」；若存在缺陷或伪闭合则写明「审计不通过，建议打回显式 Agent 整改」并列出具体 file:line 缺陷与整改建议。",
            bug.bug_id,
            bug.title,
            bug.status,
            tickets_line,
            bug.resolution.as_deref().unwrap_or("（未填写）"),
            bug.description,
            evidence_block,
            focus_line,
        );
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: format!("[深度审计] {} {}", bug.bug_id, bug.title),
                directive,
                project_id: Some(target_proj),
                creator_id: Some("user".to_string()),
                initial_owner: Some(auditor_key.clone()),
                agent_key: Some(auditor_key),
                workspace_cwd: cwd,
                subagent_role: Some(ha_types::SubagentRole::Auditor),
                task_kind: Some(ha_types::TaskKind::Search),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    /// Launches an independent read-only Reviewer (`<projectId>:reviewer`) to review the latest
    /// commits of a project for architecture conformance, code redundancy, and concrete refactor recommendations.
    pub fn create_project_code_review_task(
        self: &std::sync::Arc<Self>,
        project_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let pid = project_id.trim();
        if pid.is_empty() {
            return Err(ha_types::KernelError::Invalid("projectId 不能为空".into()));
        }
        let cwd = self.find_project_cwd(pid).ok_or_else(|| {
            ha_types::KernelError::Invalid(format!("未找到项目 {pid} 的有效工作目录"))
        })?;
        let reviewer_key = format!("{pid}:reviewer");
        let focus_line = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n- 用户重点关注：{s}"))
            .unwrap_or_default();
        let directive = format!(
            "[项目最新提交架构与冗余 Review · 独立只读 Reviewer]\n请作为独立只读架构审查者（Reviewer），审查项目 `{pid}`（工作目录：`{cwd}`）的最新提交代码（严禁修改任何文件或提交代码）：{focus_line}\n\n审查步骤：\n1. 在 `{cwd}` 下先执行只读 `git log -n 10 --oneline` 与 `git show --stat` / `git diff` 核查最近提交（默认重点审查最新 5 次提交及变更文件），并对照项目 `AGENTS.md` 核对架构边界。\n2. 围绕以下三项输出结构化报告：\n   - **一、架构一致性核查**：是否遵守单一入口/单一出口、唯一 owner、分层边界与控制面/业务隔离；是否存在越层穿透、旁路补丁、静默吞错或状态漂移。\n   - **二、代码冗余与消融审查**：是否存在同义重复实现、冗余包装/转发层、死代码、无消费的历史字段或可合并算子。\n   - **三、分级整改建议（P0 / P1 / P2）**：每条必须给出确切 `file:line` 锚点、问题根因与最小可执行消融/修复建议。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")` 返回完整 Markdown 审查报告与建议。"
        );
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: format!("[项目代码 Review] {pid} 最新提交架构与冗余审查"),
                directive,
                project_id: Some(pid.to_string()),
                creator_id: Some("user".to_string()),
                initial_owner: Some(reviewer_key.clone()),
                agent_key: Some(reviewer_key),
                workspace_cwd: Some(cwd),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn bug_lifecycle_search_reopen_and_ticket_injection() {
        let dir = std::env::temp_dir().join(format!("ha-bugs-{}", uuid::Uuid::new_v4().simple()));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Create bug and feature separately
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "SSE 断线后未自动重连",
                "前端长连接断开后 UI 停留在旧状态",
                Some("p1"),
                Some("reviewer"),
                vec!["sse".into(), "ui".into()],
                vec!["docs/ui/api/client.js:42".into()],
                "reviewer",
            )
            .unwrap();
        assert!(bug.bug_id.starts_with("BUG-"));
        assert_eq!(bug.kind, BugKind::Bug);
        assert_eq!(bug.status, BugStatus::Open);

        let feat = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "支持独立记忆审计按钮",
                "在记忆审批卡片上增加独立审计按钮",
                None,
                Some("user"),
                vec!["memory".into()],
                vec![],
                "user",
            )
            .unwrap();
        assert!(feat.bug_id.starts_with("FEAT-"));
        assert_eq!(feat.kind, BugKind::Feature);

        // 2) Resolve, then search with include_closed=true and reopen
        let resolved = rt
            .update_bug(
                &bug.bug_id,
                Some(BugStatus::Resolved),
                None,
                None,
                Some("已加指数退避重连"),
                None,
                "explicit",
            )
            .unwrap();
        assert_eq!(resolved.status, BugStatus::Resolved);

        let hits = rt.search_bugs(Some(&proj_id), "SSE 重连", Some(BugKind::Bug), true);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bug_id, bug.bug_id);

        let reopened = rt
            .reopen_bug(
                &bug.bug_id,
                "弱网切换后仍偶发停滞",
                Some("patrol log #9"),
                Some("patrol"),
                "patrol",
            )
            .unwrap();
        assert_eq!(reopened.status, BugStatus::Reopened);
        assert_eq!(reopened.reopen_count, 1);

        // 3) Create Ticket referencing bug_id -> links ticket, transitions bug to in_progress, injects bug context
        let tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "修复 SSE 重连回归",
                "按关联 Bug 修复并补回归测试",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[bug.bug_id.clone()],
            )
            .unwrap();
        assert_eq!(tkt.bug_ids, vec![bug.bug_id.clone()]);
        let after_tkt = rt.get_bug(&bug.bug_id).unwrap();
        assert_eq!(after_tkt.status, BugStatus::InProgress);
        assert!(after_tkt.linked_ticket_ids.contains(&tkt.ticket_id));

        let linked_task_id = tkt.linked_task_id.expect("ticket should create triage task");
        let task = rt.get_task(&linked_task_id).unwrap();
        assert!(task.snapshot.directive.contains(&bug.bug_id));
        assert!(task.snapshot.directive.contains("重开 1 次"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
