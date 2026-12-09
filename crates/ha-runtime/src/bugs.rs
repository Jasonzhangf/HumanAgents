use crate::KernelRuntime;
use ha_types::{BugKind, BugRecord, BugStatus, KernelError, DEFAULT_GLOBAL_PROJECT_ID};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoDispatchProjectState {
    last_dispatched_at_ms: i64,
    last_dispatched_count: usize,
    #[serde(default)]
    ticket_ids: Vec<String>,
}

fn auto_dispatch_state_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

impl KernelRuntime {
    fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    pub(crate) fn list_bugs_raw(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let path = self.bugs_journal_path();
        let Some(stamp) = Self::file_stamp(&path) else {
            return Vec::new();
        };
        if let Some((cached_stamp, cached)) =
            &*self.bugs_cache.read().unwrap_or_else(|e| e.into_inner())
        {
            if *cached_stamp == stamp {
                return cached
                    .iter()
                    .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
                    .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
                    .filter(|b| include_closed || !b.status.is_closed_like())
                    .cloned()
                    .collect();
            }
        }
        let entries = self.store.replay(&path);
        let all = ha_operators::bug_op::fold_bug_journal(entries, None, None, true);
        let out: Vec<BugRecord> = all
            .iter()
            .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
            .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
            .filter(|b| include_closed || !b.status.is_closed_like())
            .cloned()
            .collect();
        *self.bugs_cache.write().unwrap_or_else(|e| e.into_inner()) = Some((stamp, all));
        out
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
            // Single Source of Truth: reuse `compute_in_flight_ticket_ids` (pure memory truth)
            // so Sidebar, Bug List, Reconcile, and Auto-Dispatch never disagree.
            let all_tickets = self.list_structured_tickets(None);
            let active_ticket_ids = self.compute_in_flight_ticket_ids(&all_tickets);
            let live_task_texts: Vec<String> = {
                let st = self.read_state();
                let mut gate_pending: std::collections::HashSet<String> =
                    Self::collect_paused_task_ids_in_state(&st);
                if st.startup_inference_gate.paused {
                    gate_pending.extend(
                        st.startup_inference_gate.pending_task_ids.iter().cloned(),
                    );
                }
                st.tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.stage != Some(ha_types::TaskStage::Closed)
                            && !Self::is_shared_main_session_task(t)
                            && (gate_pending.contains(&t.task_id)
                                || matches!(
                                    Self::effective_task_status_in_state(&st, t),
                                    ha_types::TaskStatus::Running
                                        | ha_types::TaskStatus::Queued
                                        | ha_types::TaskStatus::Waiting
                                        | ha_types::TaskStatus::Blocked
                                        | ha_types::TaskStatus::ReadyForReview
                                ))
                    })
                    .map(|t| format!("{} {}", t.title, t.directive).to_lowercase())
                    .collect()
            };
            for b in &mut bugs {
                if b.status == BugStatus::InProgress {
                    let has_active_ticket = b
                        .linked_ticket_ids
                        .iter()
                        .any(|tid| active_ticket_ids.contains(tid));
                    let needle = b.bug_id.to_lowercase();
                    let has_live_task = live_task_texts.iter().any(|txt| txt.contains(&needle));
                    if !has_active_ticket && !has_live_task {
                        b.status = if b.reopen_count > 0 {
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
                severity: Some(ha_operators::bug_op::normalize_bug_severity(
                    severity,
                    title_trimmed,
                )),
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
        if let Some(ref st) = status {
            ha_operators::fsm::evaluate_bug_transition(&existing, st.clone(), false)
                .map_err(KernelError::Invalid)?;
            if st.is_closed_like() && updated_by != "framework-reconcile" {
                let is_obsolete = resolution
                    .or(note)
                    .map(|s| s.trim().to_ascii_lowercase().starts_with("obsolete"))
                    .unwrap_or(false);
                let live_task_ids: std::collections::HashSet<String> = self
                    .list_tasks(Some(&existing.project_id))
                    .into_iter()
                    .filter(|t| {
                        !t.snapshot.archived
                            && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
                            && matches!(
                                t.snapshot.status,
                                ha_types::TaskStatus::Queued
                                    | ha_types::TaskStatus::Running
                                    | ha_types::TaskStatus::Waiting
                                    | ha_types::TaskStatus::Blocked
                            )
                    })
                    .map(|t| t.snapshot.task_id)
                    .collect();
                let active_tkt_ids: Vec<String> = self
                    .list_structured_tickets(Some(&existing.project_id))
                    .into_iter()
                    .filter(|t| {
                        matches!(
                            t.status,
                            ha_types::TicketStatus::Open
                                | ha_types::TicketStatus::Triaged
                                | ha_types::TicketStatus::InProgress
                        ) && t
                            .bug_ids
                            .iter()
                            .any(|b| b.eq_ignore_ascii_case(&existing.bug_id))
                            && t.linked_task_id
                                .as_deref()
                                .map(|ltid| live_task_ids.contains(ltid))
                                .unwrap_or(false)
                    })
                    .map(|t| t.ticket_id)
                    .collect();
                ha_operators::fsm::validate_bug_close_no_active_tickets(
                    &existing,
                    st.clone(),
                    &active_tkt_ids,
                    is_obsolete,
                )
                .map_err(KernelError::Invalid)?;
            }
        }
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

    /// Updates a Bug/Feature record's title, description, evidence, and version note in-place
    /// (used when a linked Design deliverable is revised after approval).
    pub fn update_bug_spec(
        &self,
        bug_id: &str,
        title: Option<&str>,
        description: Option<&str>,
        note: Option<&str>,
        evidence: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        let mut data = BTreeMap::new();
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("title".into(), Value::String(t.to_string()));
        }
        if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("description".into(), Value::String(desc.to_string()));
        }
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("note".into(), Value::String(n.to_string()));
        }
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("evidence".into(), Value::String(ev.to_string()));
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

        let is_batch = unique_ids.len() > 1;
        let mut batch_by_proj: std::collections::BTreeMap<String, Vec<(String, String, String, String, bool)>> =
            std::collections::BTreeMap::new();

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
            let had_existing_ticket = self
                .find_active_ticket_for_bug(&target_proj, &bug.bug_id)
                .is_some();
            // When batching >1 bug, suppress per-ticket Explicit wakeup and send ONE consolidated
            // batch wakeup per project after all independent Tickets are resolved/reused.
            // `create_structured_ticket_with_wakeup_opt` enforces Single-Active-Ticket-Per-Bug:
            // if an unclosed persistent Ticket already exists for this bug, it REUSES that Ticket
            // instead of minting a duplicate.
            match self.create_structured_ticket_with_wakeup_opt(
                &target_proj,
                kind_str,
                &ticket_title,
                &ticket_desc,
                Some(&explicit_key),
                actor,
                None,
                &[bug.bug_id.clone()],
                None,
                is_batch,
            ) {
                Ok(tkt) => {
                    if is_batch {
                        batch_by_proj.entry(target_proj.clone()).or_default().push((
                            tkt.ticket_id.clone(),
                            bug.bug_id.clone(),
                            bug.title.clone(),
                            bug.severity.clone().unwrap_or_else(|| "p2".into()),
                            had_existing_ticket,
                        ));
                    }
                    dispatched.push(json!({
                        "bugId": bug.bug_id,
                        "ticketId": tkt.ticket_id,
                        "projectId": target_proj,
                        "explicitAgent": explicit_key,
                        "reused": had_existing_ticket,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "bugId": bug.bug_id, "error": e.to_string() }));
                }
            }
        }

        // Single consolidated wakeup per project for batch dispatches (zero N-times wakeup spam)
        for (target_proj, items) in batch_by_proj {
            let explicit_key = ha_types::default_explicit_agent_for_project(&target_proj);
            let target_cwd = self.find_project_cwd(&target_proj);
            let list_block = items
                .iter()
                .map(|(tid, bid, title, sev, reused)| {
                    let tag = if *reused { "续办已有持久化单" } else { "新单" };
                    format!("- {tid} ({tag}) | [{bid}] ({sev}) {title}")
                })
                .collect::<Vec<_>>()
                .join("\n");
            let batch_directive = format!(
                "[批量 Bug 派发清单 · 共 {} 单 · 来自 {}]\n{}\n\n请作为项目「{}」显式 Agent 一次性完成分诊并并发派发：\n1. 对以上持久化 Ticket（含续办已有单）分别调用 task.create 派发给独立隐式 Agent 并发执行（绑定对应 ticketId）；\n2. 若发现重复或已解决项，直接调用 ticket.reject / ticket.resolve 正式关闭该 Ticket；\n3. 未关闭的 Ticket 会持久保留，切勿串行阻塞。",
                items.len(),
                actor,
                list_block,
                target_proj
            );
            let _ = self.create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: format!("批量派发 Bug 分诊（{} 单）", items.len()),
                    directive: batch_directive,
                    project_id: Some(target_proj),
                    parent_task_id: None,
                    ticket_id: None,
                    creator_id: Some(actor.to_string()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key),
                    workspace_cwd: target_cwd,
                    ..Default::default()
                },
                true,
                crate::CreateTrustLevel::Internal,
            );
        }

        Ok(json!({
            "ok": !dispatched.is_empty(),
            "dispatchedCount": dispatched.len(),
            "errorCount": errors.len(),
            "dispatched": dispatched,
            "errors": errors,
        }))
    }

    /// Dispatches project Bugs directly to dedicated 1:1 `<project>:implicit` execution tasks
    /// bound to each Bug's single persistent Ticket (without polluting the user's conversational
    /// Explicit Main Session). Reuses any existing unclosed persistent Ticket and its existing
    /// implicit task session when present; never mints duplicate tickets.
    pub fn dispatch_bugs_to_implicit(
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
            let implicit_key = ha_types::default_implicit_agent_for_project(&target_proj);
            let target_cwd = self.find_project_cwd(&target_proj);
            let kind_str = if bug.kind == BugKind::Feature { "feature" } else { "bug" };
            let task_kind = if bug.kind == BugKind::Feature {
                ha_types::TaskKind::Coding
            } else {
                ha_types::TaskKind::Debug
            };
            let ticket_title = format!("[{}] {}", bug.bug_id, bug.title);
            let ticket_desc = format!(
                "项目自动派单执行（{}）：请作为项目隐式编排 Agent（{}）直接承接并推进本单根因修复与真实入口验证。\n\n要求：\n1. 在独立 Git worktree 中定位根因并实施最小闭环修复（禁止补丁绕过）；\n2. 通过真实入口验证并按项目门禁完成审查与交付；\n3. 完成后调用 ticket.resolve 与 bug.update(status=\"resolved\", ...) 正式收口，并通过 turn.end 交回 {}。",
                actor,
                implicit_key,
                explicit_key
            );
            let full_desc = format!("{ticket_desc}\n\n原始描述：\n{}", bug.description);

            if let Some(existing_tkt) = self.find_active_ticket_for_bug(&target_proj, &bug.bug_id) {
                // If already bound to a live dedicated execution task in memory, keep running without re-waking
                let already_live = existing_tkt.linked_task_id.as_deref().map_or(false, |ltid| {
                    let st = self.read_state();
                    st.tasks.get(ltid).map_or(false, |snap| {
                        !snap.archived
                            && snap.stage != Some(ha_types::TaskStage::Closed)
                            && !Self::is_shared_main_session_task(snap)
                            && matches!(
                                Self::effective_task_status_in_state(&st, snap),
                                ha_types::TaskStatus::Running
                                    | ha_types::TaskStatus::Queued
                                    | ha_types::TaskStatus::Waiting
                                    | ha_types::TaskStatus::Blocked
                                    | ha_types::TaskStatus::ReadyForReview
                            )
                    })
                });
                if already_live {
                    dispatched.push(json!({
                        "bugId": bug.bug_id,
                        "ticketId": existing_tkt.ticket_id,
                        "taskId": existing_tkt.linked_task_id,
                        "projectId": target_proj,
                        "implicitAgent": implicit_key,
                        "reused": true,
                        "alreadyLive": true,
                    }));
                    continue;
                }
                let bug_ctx = self.format_bugs_context_for_ticket(&[bug.bug_id.clone()]);
                let exec_directive = format!(
                    "[续办持久化 Ticket {} · 来自 {}]\n类型：{}\n标题：{}\n详情：{}{}\n\n请按工单要求执行并交付。完成后调用 ticket.resolve(ticketId=\"{}\", resolution=\"...\") 与 bug.update 更新状态并 turn.end 回传结果。",
                    existing_tkt.ticket_id,
                    explicit_key,
                    kind_str,
                    existing_tkt.title,
                    full_desc,
                    bug_ctx,
                    existing_tkt.ticket_id
                );
                match self.create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: format!("Ticket [{}] {}", existing_tkt.ticket_id, existing_tkt.title),
                        directive: exec_directive,
                        project_id: Some(target_proj.clone()),
                        parent_task_id: None,
                        ticket_id: Some(existing_tkt.ticket_id.clone()),
                        creator_id: Some(explicit_key.clone()),
                        initial_owner: Some(implicit_key.clone()),
                        agent_key: Some(implicit_key.clone()),
                        workspace_cwd: target_cwd,
                        task_kind: Some(task_kind),
                        ..Default::default()
                    },
                    true,
                    crate::CreateTrustLevel::Internal,
                ) {
                    Ok(exec_task) => {
                        let _ = self.update_structured_ticket(
                            &existing_tkt.ticket_id,
                            &explicit_key,
                            Some(ha_types::TicketStatus::InProgress),
                            Some(&exec_task.snapshot.task_id),
                            None,
                        );
                        if matches!(bug.status, BugStatus::Open | BugStatus::Reopened) {
                            let _ = self.update_bug(
                                &bug.bug_id,
                                Some(BugStatus::InProgress),
                                None,
                                None,
                                None,
                                Some(&existing_tkt.ticket_id),
                                actor,
                            );
                        }
                        dispatched.push(json!({
                            "bugId": bug.bug_id,
                            "ticketId": existing_tkt.ticket_id,
                            "taskId": exec_task.snapshot.task_id,
                            "projectId": target_proj,
                            "implicitAgent": implicit_key,
                            "reused": true,
                        }));
                    }
                    Err(e) => {
                        errors.push(json!({ "bugId": bug.bug_id, "error": e.to_string() }));
                    }
                }
            } else {
                // Mint ONE persistent Ticket directly assigned to `<project>:implicit` (from `<project>:explicit`),
                // which atomically spawns & binds 1 dedicated 1:1 Implicit Task without spamming Explicit chat.
                match self.create_structured_ticket_with_wakeup_opt(
                    &target_proj,
                    kind_str,
                    &ticket_title,
                    &full_desc,
                    Some(&implicit_key),
                    &explicit_key,
                    None,
                    &[bug.bug_id.clone()],
                    None,
                    false,
                ) {
                    Ok(tkt) => {
                        dispatched.push(json!({
                            "bugId": bug.bug_id,
                            "ticketId": tkt.ticket_id,
                            "taskId": tkt.linked_task_id,
                            "projectId": target_proj,
                            "implicitAgent": implicit_key,
                            "reused": false,
                        }));
                    }
                    Err(e) => {
                        errors.push(json!({ "bugId": bug.bug_id, "error": e.to_string() }));
                    }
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
                task_category: Some(ha_types::TaskCategory::DeepAudit),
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

    /// Resolves all canonical Bug / Feature IDs associated with `task_id` by traversing
    /// `task -> ticket -> bug_ids`, `ticket.linked_task_id`, `bug.linked_ticket_ids`, and
    /// parent task ancestry (up to 8 hops).
    pub fn resolve_bug_ids_for_task(&self, task_id: &str) -> Vec<String> {
        let mut collected_tasks: Vec<String> = Vec::new();
        let mut collected_tickets: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        {
            let st = self.read_state();
            let mut cur_id = Some(task_id.trim().to_string());
            for _ in 0..8 {
                let Some(tid) = cur_id.take().filter(|s| !s.is_empty()) else {
                    break;
                };
                if collected_tasks.contains(&tid) {
                    break;
                }
                collected_tasks.push(tid.clone());
                if let Some(snap) = st.tasks.get(&tid) {
                    if let Some(ref tkid) = snap.ticket_id {
                        let clean = tkid.trim();
                        if !clean.is_empty() {
                            collected_tickets.insert(clean.to_string());
                        }
                    }
                    cur_id = snap.parent_task_id.clone();
                } else {
                    break;
                }
            }
        }
        let mut bug_ids: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let tickets = self.list_structured_tickets(None);
        for tk in &tickets {
            let task_matched = tk
                .linked_task_id
                .as_deref()
                .map(|lt| collected_tasks.iter().any(|t| t == lt))
                .unwrap_or(false)
                || tk
                    .from_task_id
                    .as_deref()
                    .map(|ft| collected_tasks.iter().any(|t| t == ft))
                    .unwrap_or(false);
            if task_matched {
                collected_tickets.insert(tk.ticket_id.clone());
            }
            if task_matched || collected_tickets.contains(&tk.ticket_id) {
                for bid in &tk.bug_ids {
                    let clean = bid.trim();
                    if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                        bug_ids.push(clean.to_string());
                    }
                }
            }
        }
        if !collected_tickets.is_empty() {
            for b in self.list_bugs_raw(None, None, true) {
                if b.linked_ticket_ids
                    .iter()
                    .any(|tid| collected_tickets.contains(tid))
                    && seen.insert(b.bug_id.to_ascii_lowercase())
                {
                    bug_ids.push(b.bug_id);
                }
            }
        }
        bug_ids
    }

    /// Spawn an independent read-only Deep Audit (`SubagentRole::Auditor`) for a completed Task.
    /// When the task is linked to a Bug / Feature, anchors the review directly on that Bug / Feature;
    /// otherwise runs a standalone task review explicitly marking the missing Bug / Feature anchor.
    pub fn create_task_audit(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let linked_bugs = self.resolve_bug_ids_for_task(task_id);
        if let Some(primary_bug_id) = linked_bugs.first() {
            let mut merged_focus = format!("来源已完成任务：{task_id}");
            if linked_bugs.len() > 1 {
                merged_focus.push_str(&format!(
                    "；同任务还关联：{}",
                    linked_bugs[1..].join(", ")
                ));
            }
            if let Some(extra) = focus.map(str::trim).filter(|s| !s.is_empty()) {
                merged_focus.push_str(&format!("\n{extra}"));
            }
            if let Ok(task) = self.create_bug_review_task(primary_bug_id, Some(&merged_focus)) {
                return Ok(task);
            }
        }

        let Some(target) = self.get_task(task_id) else {
            return Err(KernelError::Invalid(format!("未找到目标任务 {task_id}")));
        };
        let snap = &target.snapshot;
        let project_id = snap.project_id.clone();
        let audit_agent_key = project_id
            .as_deref()
            .filter(|pid| !pid.is_empty() && *pid != DEFAULT_GLOBAL_PROJECT_ID)
            .map(|pid| format!("{pid}:auditor"))
            .unwrap_or_else(|| "global:auditor".to_string());
        let summary_text = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
            .unwrap_or("（无交付摘要）");
        let changed_files: Vec<String> = snap
            .checkpoint
            .as_ref()
            .and_then(|c| c.compressed.as_ref())
            .map(|comp| {
                comp.file_changes
                    .iter()
                    .map(|f| f.path.clone())
                    .take(24)
                    .collect()
            })
            .unwrap_or_default();
        let files_block = if changed_files.is_empty() {
            "（Checkpoint 未列出具体变更文件，请结合 git log / git diff / task.inspect 自行核查）".to_string()
        } else {
            changed_files
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let extra_focus = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n\n## 用户补充审计关注点\n{s}"))
            .unwrap_or_default();
        let clean_title: String = snap.title.chars().take(72).collect();
        let audit_title = format!("[独立 Review · 无关联 Bug/Feature] {clean_title}");
        let directive = format!(
            "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已完成任务进行严格、基于真实代码与运行证据的深度审查（严禁修改生产代码）。\n\n\
## 锚点说明（无关联 Bug / Feature）\n\
- 该任务未关联任何 Bug 或 Feature 记录，本次独立按该任务自身的交付目标、摘要与代码变更进行 Review。\n\
- 若该任务属于开发/修复/调试类工作（coding / develop / debug / feature）却未挂接 Bug 或 Feature，请在报告中明确指出以便验收把关。\n\n\
## 被审计任务信息\n\
- 任务 ID：{task_id}\n\
- 标题：{title}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始任务描述：\n{orig_directive}\n\n\
- 交付摘要：\n{summary}\n\n\
- 记录的变更文件：\n{files_block}{extra_focus}\n\n\
## 必查审计维度（逐项给出真实文件:行号或命令实测证据）\n\
1. 架构符合度：是否符合本项目的架构边界、唯一 owner、分层收口与「骨架 + 算子 + 配置」原则。\n\
2. 硬编码与补丁排查：是否存在硬编码、魔法字符串、临时兜底、静默吞错或绕过式补丁。\n\
3. 真实完成度核验：对照原始任务描述与源码/git 证据核实是否真实完成。\n\
4. 潜在风险评估：给出明确结论（通过 / 有风险需关注 / 必须返工）与最小修复建议。\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
            task_id = snap.task_id,
            title = snap.title,
            proj = project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
            cwd = snap.workspace_cwd.as_deref().unwrap_or("（未指定）"),
            orig_directive = snap.directive.chars().take(2400).collect::<String>(),
            summary = summary_text.chars().take(1600).collect::<String>(),
            files_block = files_block,
            extra_focus = extra_focus,
        );
        let audit_task_id = format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                task_id: Some(audit_task_id),
                title: audit_title,
                directive,
                project_id,
                parent_task_id: None,
                ticket_id: None,
                agent_key: Some(audit_agent_key),
                workspace_cwd: snap.workspace_cwd.clone(),
                creator_id: Some("user".to_string()),
                subagent_role: Some(ha_types::SubagentRole::Auditor),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::DeepAudit),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    /// Batch independent Review for completed Board tasks:
    /// - Tasks linked to a Bug/Feature are grouped & deduplicated by `bug_id` and reviewed via
    ///   `create_bug_review_task` (anchored on the Bug/Feature ledger record).
    /// - Tasks with NO linked Bug/Feature are listed separately in `unlinkedTasks` and reviewed
    ///   individually via `create_task_audit` with an explicit unlinked banner.
    pub fn batch_review_completed_tasks(
        self: &std::sync::Arc<Self>,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, KernelError> {
        let mut clean_ids: Vec<String> = Vec::new();
        let mut seen_tids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for raw in task_ids {
            let tid = raw.trim();
            if !tid.is_empty() && seen_tids.insert(tid.to_string()) {
                clean_ids.push(tid.to_string());
            }
        }
        if clean_ids.is_empty() {
            return Err(KernelError::Invalid("请至少选择一项已完成任务".into()));
        }

        let mut bug_groups: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut unlinked_ids: Vec<String> = Vec::new();
        for tid in &clean_ids {
            let linked = self.resolve_bug_ids_for_task(tid);
            if linked.is_empty() {
                unlinked_ids.push(tid.clone());
            } else {
                for bid in linked {
                    bug_groups.entry(bid).or_default().push(tid.clone());
                }
            }
        }

        let mut bug_anchored: Vec<Value> = Vec::new();
        let mut unlinked_tasks: Vec<Value> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();

        for (bid, source_tids) in bug_groups {
            let bug_meta = self.get_bug(&bid);
            let mut merged_focus = format!("来源已完成任务：{}", source_tids.join(", "));
            if let Some(extra) = focus.map(str::trim).filter(|s| !s.is_empty()) {
                merged_focus.push_str(&format!("\n{extra}"));
            }
            match self.create_bug_review_task(&bid, Some(&merged_focus)) {
                Ok(review_task) => {
                    bug_anchored.push(json!({
                        "bugId": bid,
                        "kind": bug_meta.as_ref().map(|b| b.kind.clone()),
                        "title": bug_meta.as_ref().map(|b| b.title.clone()).unwrap_or_else(|| bid.clone()),
                        "taskIds": source_tids,
                        "reviewTaskId": review_task.snapshot.task_id,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "target": bid, "error": e.to_string() }));
                }
            }
        }

        for tid in unlinked_ids {
            let title = self
                .get_task(&tid)
                .map(|t| t.snapshot.title)
                .unwrap_or_else(|| tid.clone());
            match self.create_task_audit(&tid, focus) {
                Ok(review_task) => {
                    unlinked_tasks.push(json!({
                        "taskId": tid,
                        "title": title,
                        "reviewTaskId": review_task.snapshot.task_id,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "target": tid, "error": e.to_string() }));
                }
            }
        }

        let dispatched_count = bug_anchored.len() + unlinked_tasks.len();
        Ok(json!({
            "ok": true,
            "dispatchedCount": dispatched_count,
            "failedCount": errors.len(),
            "bugAnchored": bug_anchored,
            "unlinkedTasks": unlinked_tasks,
            "errors": errors,
        }))
    }

    /// Spawn N independent concurrent read-only Deep Audit (`SubagentRole::Auditor`) tasks in parallel
    /// for a project (one dedicated audit task per checked dimension, no monolithic merge or serial queue).
    pub fn dispatch_auditor_batch(
        self: &std::sync::Arc<Self>,
        project_id: &str,
        workspace_cwd: Option<&str>,
        items: &[(String, String)],
    ) -> Result<Vec<crate::ProjectedTask>, KernelError> {
        if items.is_empty() {
            return Err(KernelError::Invalid("至少需要勾选 1 项审计维度".into()));
        }
        let pid = ha_types::canonical_project_id(project_id).to_string();
        let audit_agent_key =
            ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Auditor);
        let resolved_cwd = workspace_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.find_project_cwd(&pid));
        let mut created = Vec::with_capacity(items.len());
        for (title, directive) in items {
            let clean_title = title.trim();
            let clean_dir = directive.trim();
            if clean_title.is_empty() || clean_dir.is_empty() {
                continue;
            }
            let audit_task_id =
                format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let task = self.create_task(
                ha_operators::task_ops::TaskCreateInput {
                    task_id: Some(audit_task_id),
                    title: format!("[深度审计] {clean_title}"),
                    directive: clean_dir.to_string(),
                    project_id: Some(pid.clone()),
                    parent_task_id: None,
                    ticket_id: None,
                    agent_key: Some(audit_agent_key.clone()),
                    workspace_cwd: resolved_cwd.clone(),
                    creator_id: Some("user".to_string()),
                    subagent_role: Some(ha_types::SubagentRole::Auditor),
                    task_kind: Some(ha_types::TaskKind::Search),
                    task_category: Some(ha_types::TaskCategory::DeepAudit),
                    ..Default::default()
                },
                true,
                crate::CreateTrustLevel::Internal,
            )?;
            created.push(task);
        }
        Ok(created)
    }

    /// Spawn an independent read-only Deep Audit (`SubagentRole::Auditor`) for a Ticket.
    pub fn create_ticket_audit(
        self: &std::sync::Arc<Self>,
        ticket_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let Some(ticket) = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
        else {
            return Err(KernelError::Invalid(format!("未找到目标 Ticket {ticket_id}")));
        };
        if let Some(existing) = self
            .list_tasks(None)
            .into_iter()
            .find(|t| t.snapshot.ticket_id.as_deref() == Some(ticket_id))
        {
            return self.create_task_audit(&existing.snapshot.task_id, focus);
        }
        let project_id = ticket.project_id.clone();
        let workspace_cwd = if !project_id.trim().is_empty() {
            self.find_project_cwd(&project_id)
        } else {
            None
        };
        let audit_agent_key =
            if !project_id.is_empty() && project_id != DEFAULT_GLOBAL_PROJECT_ID {
                format!("{project_id}:auditor")
            } else {
                "global:auditor".to_string()
            };
        let extra_focus = focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n\n## 用户补充审计关注点\n{s}"))
            .unwrap_or_default();
        let clean_title: String = ticket.title.chars().take(72).collect();
        let audit_title = format!("[深度审计] [{ticket_id}] {clean_title}");
        let directive = format!(
            "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已结案协作单及其代码交付进行严格审查（严禁修改生产代码）。\n\n\
## 被审计 Ticket 信息\n\
- Ticket ID：{ticket_id}\n\
- 标题：{title}\n\
- 状态：{status}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始需求描述：\n{desc}\n\n\
- 结案 / 交付摘要：\n{resolution}{extra_focus}\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
            ticket_id = ticket.ticket_id,
            title = ticket.title,
            status = format!("{:?}", ticket.status),
            proj = if project_id.is_empty() {
                DEFAULT_GLOBAL_PROJECT_ID
            } else {
                project_id.as_str()
            },
            cwd = workspace_cwd.as_deref().unwrap_or("（未指定）"),
            desc = ticket.description.chars().take(2400).collect::<String>(),
            resolution = ticket
                .resolution
                .as_deref()
                .unwrap_or("（无结案摘要）")
                .chars()
                .take(2000)
                .collect::<String>(),
            extra_focus = extra_focus,
        );
        let audit_task_id = format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                task_id: Some(audit_task_id),
                title: audit_title,
                directive,
                project_id: (!project_id.is_empty()).then_some(project_id),
                parent_task_id: None,
                ticket_id: Some(ticket.ticket_id.clone()),
                agent_key: Some(audit_agent_key),
                workspace_cwd,
                creator_id: Some("user".to_string()),
                subagent_role: Some(ha_types::SubagentRole::Auditor),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::DeepAudit),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    /// Bounce a completed Audit task back to its project's Explicit Agent / CEO for rework.
    pub fn create_audit_rework_task(
        self: &std::sync::Arc<Self>,
        audit_task_id: &str,
        note: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let Some(audit_task) = self.get_task(audit_task_id) else {
            return Err(KernelError::Invalid(format!("未找到审计任务 {audit_task_id}")));
        };
        let snap = &audit_task.snapshot;
        let project_id = snap.project_id.clone();
        let owner_agent_key = project_id
            .as_deref()
            .filter(|pid| !pid.is_empty() && *pid != DEFAULT_GLOBAL_PROJECT_ID)
            .map(|pid| format!("{pid}:explicit"))
            .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
        let audit_report = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
            .unwrap_or("（审计任务未生成摘要，请查看原审计会话详情）");
        let user_note = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n\n## 用户补充打回意见\n{s}"))
            .unwrap_or_default();
        let clean_title: String = snap.title.chars().take(68).collect();
        let rework_title = format!("[审计打回整改] {clean_title}");
        let directive = format!(
            "用户已审阅独立深度审计报告（审计任务 `{audit_id}`），决定将任务打回项目负责人继续整改。\n\n\
## 原审计任务标题\n{orig_title}\n\n\
## 独立深度审计结论与意见\n{report}{user_note}\n\n\
## 整改要求\n\
1. 作为项目负责人，请立即逐条核查上述审计发现；\n\
2. 派发具体修复任务给隐式编排与 worker，在独占 worktree 中完成根因修复与真实入口验证；\n\
3. 通过独立复核并按项目标准流程完成 commit / push 后，再回报用户并关闭本整改任务。",
            audit_id = snap.task_id,
            orig_title = snap.title,
            report = audit_report.chars().take(4000).collect::<String>(),
            user_note = user_note,
        );
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: rework_title,
                directive,
                project_id,
                agent_key: Some(owner_agent_key),
                workspace_cwd: snap.workspace_cwd.clone(),
                creator_id: Some("user".to_string()),
                task_kind: Some(ha_types::TaskKind::Coding),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    fn auto_dispatch_state_path(&self) -> PathBuf {
        self.config.data_root.join("auto-dispatch-state.json")
    }

    fn load_auto_dispatch_state(&self) -> BTreeMap<String, AutoDispatchProjectState> {
        let _guard = auto_dispatch_state_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = self.auto_dispatch_state_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return BTreeMap::new();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn record_auto_dispatch_state(
        &self,
        proj_id: &str,
        now_ms: i64,
        count: usize,
        ticket_ids: Vec<String>,
    ) {
        let _guard = auto_dispatch_state_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = self.auto_dispatch_state_path();
        let mut map: BTreeMap<String, AutoDispatchProjectState> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        map.insert(
            proj_id.to_string(),
            AutoDispatchProjectState {
                last_dispatched_at_ms: now_ms,
                last_dispatched_count: count,
                ticket_ids,
            },
        );
        if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    /// Clears the persisted auto-dispatch cooldown for a project (e.g. when the user explicitly
    /// toggles auto-dispatch ON so replenishment starts immediately).
    pub fn clear_auto_dispatch_cooldown(&self, proj_id: &str) {
        let _guard = auto_dispatch_state_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = self.auto_dispatch_state_path();
        let mut map: BTreeMap<String, AutoDispatchProjectState> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        if map.remove(proj_id).is_some() {
            if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        }
    }

    /// Single Source of Truth evaluating a project's auto-dispatch gate state.
    /// Shared by both `get_auto_dispatch_status_map` (UI) and `evaluate_project_automations` (execution)
    /// so UI status and execution gate never diverge.
    fn compute_project_dispatch_gate(
        proj: &crate::ProjectNode,
        pool_tier: ha_operators::provider_health_op::ProviderPoolHealthTier,
        in_progress: usize,
        open_count: usize,
        pending_triage: usize,
        dispatch_cooldown_env: Option<u64>,
        last_rec: Option<&AutoDispatchProjectState>,
        now_ms: i64,
    ) -> (&'static str, String, usize, u64, u64, Option<i64>) {
        let configured_target = proj.auto_dispatch_idle_threshold;
        // Never auto-freeze or throttle dispatch based on provider health.
        let _ = pool_tier;
        let effective_target = configured_target;
        let cooldown_secs =
            dispatch_cooldown_env.unwrap_or(proj.auto_dispatch_cooldown_secs.max(30));
        // Persisted across daemon restarts: wall-clock elapsed seconds since `last_dispatched_at_ms`
        // so restarting the daemon NEVER resets cooldown or re-fires duplicate dispatches.
        let cooldown_remaining_secs = last_rec
            .map(|rec| {
                let elapsed_secs = ((now_ms - rec.last_dispatched_at_ms).max(0) / 1000) as u64;
                cooldown_secs.saturating_sub(elapsed_secs)
            })
            .unwrap_or(0);
        let next_eligible_at_ms = if cooldown_remaining_secs > 0 {
            Some(now_ms + (cooldown_remaining_secs as i64) * 1000)
        } else {
            None
        };

        let (phase, label) = if !proj.auto_dispatch_bugs_enabled {
            ("disabled", "已关闭".to_string())
        } else if in_progress >= effective_target {
            ("full", format!("处理中 {in_progress}/{effective_target} · 已满"))
        } else if pending_triage > 0 {
            (
                "awaiting_triage",
                format!("处理中 {in_progress}/{effective_target} · 待显式分诊 {pending_triage} 单"),
            )
        } else if open_count == 0 {
            (
                "no_candidates",
                format!("处理中 {in_progress}/{effective_target} · 无待派发 Bug"),
            )
        } else if cooldown_remaining_secs > 0 {
            let mm = cooldown_remaining_secs / 60;
            let ss = cooldown_remaining_secs % 60;
            (
                "cooldown",
                format!("处理中 {in_progress}/{effective_target} · 补齐冷却 {mm:02}:{ss:02}"),
            )
        } else {
            (
                "ready",
                format!("处理中 {in_progress}/{effective_target} · 即将补齐"),
            )
        };
        (
            phase,
            label,
            effective_target,
            cooldown_secs,
            cooldown_remaining_secs,
            next_eligible_at_ms,
        )
    }

    /// Returns live per-project auto-dispatch status (in-progress count, target, backpressure gate,
    /// provider health tier, and human-readable status label) for immediate UI visibility.
    pub fn get_auto_dispatch_status_map(&self) -> Value {
        let global_pool_tier = self.provider_pool_health_tier();
        let pool_tier = if global_pool_tier == ha_operators::provider_health_op::ProviderPoolHealthTier::Outage {
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage
        } else {
            self.role_health_tier("explicit")
        };
        let pool_tier_str = match pool_tier {
            ha_operators::provider_health_op::ProviderPoolHealthTier::Healthy => "healthy",
            ha_operators::provider_health_op::ProviderPoolHealthTier::Degraded => "degraded",
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage => "outage",
        };
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        let projects: Vec<crate::ProjectNode> = {
            let st = self.read_state();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .cloned()
                .collect()
        };
        let all_active_bugs = self.list_bugs(None, None, false);
        let all_tickets = self.list_structured_tickets(None);
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&all_tickets);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let persisted_map = self.load_auto_dispatch_state();
        let mut out = serde_json::Map::new();
        for proj in projects {
            let mut in_progress = 0usize;
            let mut open_count = 0usize;
            for b in &all_active_bugs {
                if b.project_id == proj.id {
                    match b.status {
                        BugStatus::InProgress => in_progress += 1,
                        BugStatus::Open | BugStatus::Reopened => open_count += 1,
                        _ => {}
                    }
                }
            }
            // Pure memory truth: only count untriaged Open tickets that are ACTUALLY in-flight
            // (i.e. target project's Explicit Main Session is genuinely Running/Queued right now).
            let pending_triage = all_tickets
                .iter()
                .filter(|t| {
                    t.project_id == proj.id
                        && t.status == ha_types::TicketStatus::Open
                        && t.linked_task_id.as_deref().map(str::trim).unwrap_or("").is_empty()
                        && in_flight_ticket_ids.contains(&t.ticket_id)
                })
                .count();
            let rec = persisted_map.get(&proj.id);
            let (phase, label, effective_target, cooldown_secs, cooldown_remaining_secs, next_eligible_at_ms) =
                Self::compute_project_dispatch_gate(
                    &proj,
                    pool_tier,
                    in_progress,
                    open_count,
                    pending_triage,
                    dispatch_cooldown_env,
                    rec,
                    now_ms,
                );
            let last_dispatched_at_ms = rec.map(|r| r.last_dispatched_at_ms);
            let last_dispatched_count = rec.map(|r| r.last_dispatched_count).unwrap_or(0);

            out.insert(
                proj.id.clone(),
                json!({
                    "enabled": proj.auto_dispatch_bugs_enabled,
                    "inProgressCount": in_progress,
                    "openCount": open_count,
                    "pendingTriageCount": pending_triage,
                    "configuredThreshold": proj.auto_dispatch_idle_threshold,
                    "effectiveThreshold": effective_target,
                    "cooldownSecs": cooldown_secs,
                    "cooldownRemainingSecs": cooldown_remaining_secs,
                    "nextEligibleAtMs": next_eligible_at_ms,
                    "lastDispatchedAtMs": last_dispatched_at_ms,
                    "lastDispatchedCount": last_dispatched_count,
                    "poolHealthTier": pool_tier_str,
                    "phase": phase,
                    "label": label,
                }),
            );
        }
        Value::Object(out)
    }

    /// Evaluates per-project automation switches (`autoAuditEnabled` and `autoDispatchBugsEnabled`).
    /// Both switches default to `false` (OFF), so projects without explicit opt-in are skipped.
    pub fn evaluate_project_automations(self: &std::sync::Arc<Self>) -> Value {
        if self.is_restarting_freeze() {
            return json!({ "ok": true, "evaluated": 0, "skipped": "restarting_freeze", "auditsTriggered": [], "bugsDispatched": [] });
        }
        use std::time::{Duration, Instant};

        let cooldown_secs = std::env::var("HA_AUTO_AUDIT_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1800);
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());

        // Snapshot projects with at least one automation switch explicitly enabled.
        let enabled_projects: Vec<crate::ProjectNode> = {
            let st = self.read_state();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .filter(|p| p.auto_audit_enabled || p.auto_dispatch_bugs_enabled)
                .cloned()
                .collect()
        };
        if enabled_projects.is_empty() {
            return json!({ "ok": true, "evaluated": 0, "auditsTriggered": [], "bugsDispatched": [] });
        }

        // Never auto-freeze auto-audit or auto-dispatch based on provider health;
        // real inference outcomes naturally drive observability in the 10-minute rolling window.
        let mut audits_triggered: Vec<Value> = Vec::new();
        let mut bugs_dispatched: Vec<Value> = Vec::new();

        for proj in enabled_projects {
            if self.is_project_paused(&proj.id) {
                continue;
            }
            // 1. Auto-Audit
            if proj.auto_audit_enabled {
                let active_bug_count = self
                    .list_bugs(Some(&proj.id), Some(BugKind::Bug), false)
                    .len();
                let has_live_audit = {
                    let st = self.read_state();
                    st.tasks.values().any(|t| {
                        !t.archived
                            && t.stage != Some(ha_types::TaskStage::Closed)
                            && !t.status.is_terminal()
                            && t.project_id.as_deref() == Some(proj.id.as_str())
                            && t.is_deep_audit()
                    })
                };
                let within_cooldown = {
                    let map = self
                        .last_auto_audit
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    map.get(&proj.id)
                        .map(|t| t.elapsed() < Duration::from_secs(cooldown_secs))
                        .unwrap_or(false)
                };
                if active_bug_count <= proj.auto_audit_bug_threshold
                    && !has_live_audit
                    && !within_cooldown
                {
                    let title = format!("{} 框架架构与功能合规自动审计", proj.name);
                    let directive = format!(
                        "你是项目「{}」（{}）的独立只读审计员（触发原因：当前活跃 Bug 数为 {}，已低于/等于自动审计阈值 {}）。\n\
                         请对本项目执行框架架构合规性审计与核心功能缺陷审计：\n\
                         1. 检查是否违反项目 AGENTS.md 硬红线、唯一 owner、分层收口、状态机不变量及控制面/业务面隔离；\n\
                         2. 检查核心功能路径是否存在真实 Bug、竞态、静默吞错或资源泄漏；\n\
                         3. 对每项有源码/日志实证确认的违规或缺陷，直接调用 `bug.create`（projectId=\"{}\"）入账登记，严禁猜测或空报；\n\
                         4. 仅做只读排查与建单，不直接改代码，最后通过 `turn.end` 汇总本轮审计结论。",
                        proj.name, proj.id, active_bug_count, proj.auto_audit_bug_threshold, proj.id
                    );
                    let cwd_opt = if proj.cwd.trim().is_empty() {
                        None
                    } else {
                        Some(proj.cwd.as_str())
                    };
                    if let Ok(created) =
                        self.dispatch_auditor_batch(&proj.id, cwd_opt, &[(title, directive)])
                    {
                        if let Some(first) = created.first() {
                            self.last_auto_audit
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(proj.id.clone(), Instant::now());
                            audits_triggered.push(json!({
                                "projectId": proj.id,
                                "taskId": first.snapshot.task_id,
                                "activeBugs": active_bug_count,
                                "threshold": proj.auto_audit_bug_threshold,
                            }));
                        }
                    }
                }
            }

            // 2. Auto-Dispatch Bugs: driven strictly by `compute_project_dispatch_gate` (same gate as UI).
            if proj.auto_dispatch_bugs_enabled {
                let proj_bugs = self.list_bugs(Some(&proj.id), None, false);
                let in_progress_count = proj_bugs
                    .iter()
                    .filter(|b| b.status == BugStatus::InProgress)
                    .count();
                let open_count = proj_bugs
                    .iter()
                    .filter(|b| matches!(b.status, BugStatus::Open | BugStatus::Reopened))
                    .count();
                let proj_tickets = self.list_structured_tickets(Some(&proj.id));
                let in_flight_ids = self.compute_in_flight_ticket_ids(&proj_tickets);
                let pending_triage = proj_tickets
                    .iter()
                    .filter(|t| {
                        t.status == ha_types::TicketStatus::Open
                            && t.linked_task_id.as_deref().map(str::trim).unwrap_or("").is_empty()
                            && in_flight_ids.contains(&t.ticket_id)
                    })
                    .count();
                let dispatch_tier = ha_operators::provider_health_op::ProviderPoolHealthTier::Healthy;
                let now_ms = chrono::Utc::now().timestamp_millis();
                let persisted_map = self.load_auto_dispatch_state();
                let (phase, _, target_in_progress, dispatch_cooldown_secs, _, _) =
                    Self::compute_project_dispatch_gate(
                        &proj,
                        dispatch_tier,
                        in_progress_count,
                        open_count,
                        pending_triage,
                        dispatch_cooldown_env,
                        persisted_map.get(&proj.id),
                        now_ms,
                    );
                if phase == "ready" && in_progress_count < target_in_progress {
                    let slots = target_in_progress - in_progress_count;
                    // Priority 1: resume Bugs that ALREADY have an unclosed persistent Ticket
                    // (`Open` | `Triaged` | `InProgress`) so restarts continue existing Tickets
                    // instead of minting new ones.
                    // Priority 2: only fill remaining slots with Open/Reopened Bugs that have no active Ticket.
                    let active_ticket_bug_ids: std::collections::HashSet<String> = proj_tickets
                        .iter()
                        .filter(|t| {
                            matches!(
                                t.status,
                                ha_types::TicketStatus::Open
                                    | ha_types::TicketStatus::Triaged
                                    | ha_types::TicketStatus::InProgress
                            )
                        })
                        .flat_map(|t| t.bug_ids.iter().map(|b| b.to_ascii_lowercase()))
                        .collect();
                    let open_bugs: Vec<&BugRecord> = proj_bugs
                        .iter()
                        .filter(|b| matches!(b.status, BugStatus::Open | BugStatus::Reopened))
                        .collect();
                    let mut candidate_ids: Vec<String> = Vec::with_capacity(slots);
                    for b in &open_bugs {
                        if candidate_ids.len() >= slots {
                            break;
                        }
                        if active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                            candidate_ids.push(b.bug_id.clone());
                        }
                    }
                    for b in &open_bugs {
                        if candidate_ids.len() >= slots {
                            break;
                        }
                        if !active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                            candidate_ids.push(b.bug_id.clone());
                        }
                    }
                    if !candidate_ids.is_empty() {
                        if let Ok(res) =
                            self.dispatch_bugs_to_implicit(&candidate_ids, "auto-dispatch")
                        {
                            let ticket_ids: Vec<String> = res
                                .get("dispatched")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|item| {
                                            item.get("ticketId")
                                                .and_then(|s| s.as_str())
                                                .map(ToString::to_string)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            self.record_auto_dispatch_state(
                                &proj.id,
                                now_ms,
                                candidate_ids.len(),
                                ticket_ids,
                            );
                            bugs_dispatched.push(json!({
                                "projectId": proj.id,
                                "bugIds": candidate_ids,
                                "inProgressBugs": in_progress_count,
                                "targetInProgress": target_in_progress,
                                "cooldownSecs": dispatch_cooldown_secs,
                                "result": res,
                            }));
                        }
                    }
                }
            }
        }

        json!({
            "ok": true,
            "auditsTriggered": audits_triggered,
            "bugsDispatched": bugs_dispatched,
        })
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

        // Cross-project ticket wakes the project's Explicit Main Session without misbinding `linked_task_id`
        assert!(
            tkt.linked_task_id.is_none(),
            "shared Explicit Main Session must NOT be bound as Ticket.linked_task_id"
        );
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let task = rt
            .list_tasks(Some(&proj_id))
            .into_iter()
            .find(|t| t.snapshot.agent_key.as_deref() == Some(explicit_key.as_str()))
            .expect("explicit triage session should be woken");
        assert!(task.snapshot.directive.contains(&bug.bug_id));
        assert!(task.snapshot.directive.contains("重开 1 次"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn project_auto_audit_and_auto_dispatch_respect_toggles_and_thresholds() {
        let dir = std::env::temp_dir().join(format!(
            "ha-auto-pol-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("AutoProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Defaults MUST be OFF (false): evaluation does nothing even with 0 bugs and 0 running tasks
        assert!(!ws.projects[0].auto_audit_enabled);
        assert!(!ws.projects[0].auto_dispatch_bugs_enabled);
        let r0 = rt.evaluate_project_automations();
        assert_eq!(r0["auditsTriggered"].as_array().unwrap().len(), 0);
        assert_eq!(r0["bugsDispatched"].as_array().unwrap().len(), 0);

        // 2) Create 1 open bug (<= threshold 2) and enable auto-audit only
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "示例缺陷",
                "复现路径清晰",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let updated = rt
            .update_project_with_automation(
                &proj_id,
                None,
                None,
                Some(true),
                Some(2),
                Some(false),
                Some(10),
                Some(300),
            )
            .unwrap();
        assert!(updated.auto_audit_enabled);
        assert_eq!(updated.auto_audit_bug_threshold, 2);
        assert!(!updated.auto_dispatch_bugs_enabled);
        assert_eq!(updated.auto_dispatch_idle_threshold, 10);
        assert_eq!(updated.auto_dispatch_cooldown_secs, 300);

        let r1 = rt.evaluate_project_automations();
        assert_eq!(r1["auditsTriggered"].as_array().unwrap().len(), 1);
        assert_eq!(r1["bugsDispatched"].as_array().unwrap().len(), 0);

        // Second tick while audit task is still live must NOT double-trigger
        let r1b = rt.evaluate_project_automations();
        assert_eq!(r1b["auditsTriggered"].as_array().unwrap().len(), 0);

        // 3) Enable auto-dispatch with target in-progress bugs = 2, cooldown = 300s
        //    Even though an audit task is already live, `in_progress_bugs == 0 < 2`,
        //    so the open bug MUST be dispatched.
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(false),
            None,
            Some(true),
            Some(2),
            Some(300),
        )
        .unwrap();
        let r2 = rt.evaluate_project_automations();
        assert_eq!(r2["bugsDispatched"].as_array().unwrap().len(), 1);
        assert_eq!(r2["bugsDispatched"][0]["bugIds"][0], bug.bug_id);
        assert_eq!(r2["bugsDispatched"][0]["inProgressBugs"], 0);
        assert_eq!(r2["bugsDispatched"][0]["targetInProgress"], 2);
        let after = rt.get_bug(&bug.bug_id).unwrap();
        assert_eq!(after.status, BugStatus::InProgress);

        // 3b) Delayed replenishment (cooldown): adding a second Open bug while `in_progress == 1 < 2`
        //     MUST NOT immediately fire another dispatch during the cooldown window.
        let bug2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "示例缺陷2",
                "等待冷却期后再补齐",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let r2_cooldown = rt.evaluate_project_automations();
        assert_eq!(
            r2_cooldown["bugsDispatched"].as_array().unwrap().len(),
            0,
            "must not re-trigger auto-dispatch during cooldown gap"
        );
        assert_eq!(rt.get_bug(&bug2.bug_id).unwrap().status, BugStatus::Open);

        // 4) Provider health observability MUST NOT auto-freeze background automation or inference:
        //    Even when providers record failures within the 10-minute rolling window, automation
        //    is never paused with `pausedByProviderHealth`.
        let enabled_pids: Vec<String> = {
            let st = rt.read_state();
            st.provider_pool
                .values()
                .filter(|e| e.enabled)
                .map(|e| e.id.clone())
                .collect()
        };
        assert!(!enabled_pids.is_empty());
        for pid in &enabled_pids {
            for _ in 0..3 {
                rt.record_provider_outcome(pid, false, 5000, None, Some("network down"));
            }
        }
        assert_eq!(
            rt.provider_pool_health_tier(),
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage
        );
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(true),
            Some(5),
            Some(true),
            Some(3),
            None,
        )
        .unwrap();
        let r_outage = rt.evaluate_project_automations();
        assert!(
            r_outage.get("pausedByProviderHealth").is_none(),
            "provider health must NEVER auto-freeze automation or inference"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_dispatch_does_not_misbind_shared_explicit_session_or_mass_close_on_reconcile() {
        let dir = std::env::temp_dir().join(format!(
            "ha-batch-misbind-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("BatchProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // Pre-create a shared Explicit Main Session for this project
        let explicit_key = format!("{proj_id}:explicit");
        let existing_explicit = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Existing Explicit Main Session".into(),
                    directive: "general chat".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let shared_tid = existing_explicit.snapshot.task_id.clone();

        // Create 3 Open bugs and batch-dispatch them via auto-dispatch
        let mut bug_ids = Vec::new();
        for i in 1..=3 {
            let b = rt
                .create_bug(
                    Some(&proj_id),
                    BugKind::Bug,
                    &format!("Bug #{i}"),
                    &format!("desc {i}"),
                    Some("p1"),
                    Some("test"),
                    vec![],
                    vec![],
                    "tester",
                )
                .unwrap();
            bug_ids.push(b.bug_id);
        }
        let disp = rt
            .dispatch_bugs_to_explicit(&bug_ids, "auto-dispatch")
            .expect("batch dispatch");
        assert_eq!(disp["dispatchedCount"], 3);
        let tkt1_id = disp["dispatched"][0]["ticketId"].as_str().unwrap().to_string();

        // 1) While Explicit Main Session IS actively running in memory (`st.active`),
        //    all 3 dispatched bugs MUST show `InProgress` and reconciler closes 0 tickets.
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.insert(shared_tid.clone());
            if let Some(snap) = st.tasks.get_mut(&shared_tid) {
                snap.status = ha_types::TaskStatus::Running;
            }
        }
        let rec_busy = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec_busy["reconciledTickets"], 0);
        for bid in &bug_ids {
            assert_eq!(rt.get_bug(bid).unwrap().status, BugStatus::InProgress);
        }

        // 2) Explicit spawns a dedicated Implicit task (running in memory) for Bug #1 only,
        //    then Explicit finishes (`Succeeded`, removed from `st.active`/`st.queue`) without
        //    spawning tasks for Bug #2/#3:
        //    - Bug #1 stays `InProgress` (its dedicated Implicit task IS running in memory!)
        //    - Bug #2/#3 immediately reconcile back to `Open` (NO ghost InProgress when Explicit is idle!)
        let implicit_key = format!("{proj_id}:implicit");
        let ded_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: format!("Fix {}", bug_ids[0]),
                    directive: "dedicated fix".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(tkt1_id.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let ded_tid = ded_task.snapshot.task_id.clone();
        let _ = rt.update_structured_ticket(
            &tkt1_id,
            &explicit_key,
            Some(ha_types::TicketStatus::InProgress),
            Some(&ded_tid),
            None,
        );
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&shared_tid);
            st.queue.retain(|id| id != &shared_tid);
            if let Some(snap) = st.tasks.get_mut(&shared_tid) {
                snap.status = ha_types::TaskStatus::Succeeded;
            }
            st.active.insert(ded_tid.clone());
            if let Some(snap) = st.tasks.get_mut(&ded_tid) {
                snap.status = ha_types::TaskStatus::Running;
            }
        }
        let rec_after = rt.reconcile_global_ticket_and_bug_states();
        // Persistent Ticket Invariant: unclosed Tickets for Bug #2/#3 MUST stay Open (NOT rejected!),
        // while Bug #2/#3 display status accurately reflects `Open` (0 live execution in memory).
        assert_eq!(
            rec_after["reconciledTickets"], 0,
            "persistent open tickets must NOT be auto-rejected when Explicit is idle: {rec_after}"
        );
        let tkt_count_before = rt.list_structured_tickets(Some(&proj_id)).len();
        assert_eq!(tkt_count_before, 3);
        assert_eq!(rt.get_bug(&bug_ids[0]).unwrap().status, BugStatus::InProgress);
        assert_eq!(rt.get_bug(&bug_ids[1]).unwrap().status, BugStatus::Open);
        assert_eq!(rt.get_bug(&bug_ids[2]).unwrap().status, BugStatus::Open);

        // 3) Daemon crash/restart memory-truth & persistent ticket reuse check:
        //    Clear `st.active`/`st.queue` (simulating restart).
        //    - `list_bugs` & `autoDispatchStatus` accurately show 0 running in memory.
        //    - Re-dispatching the exact same bugs MUST REUSE the 3 existing persistent Tickets
        //      and create ZERO new Tickets!
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.clear();
            st.queue.clear();
        }
        assert_eq!(rt.get_bug(&bug_ids[0]).unwrap().status, BugStatus::Open);
        let disp2 = rt
            .dispatch_bugs_to_explicit(&bug_ids, "auto-dispatch")
            .expect("re-dispatch after restart");
        assert_eq!(disp2["dispatchedCount"], 3);
        assert_eq!(disp2["dispatched"][0]["ticketId"], tkt1_id);
        assert_eq!(disp2["dispatched"][0]["reused"], true);
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "re-dispatch after restart must reuse existing persistent tickets and mint 0 duplicates"
        );

        // 4) Persisted auto-dispatch cooldown survives fresh KernelRuntime restart on same `data_root`
        //    Clear in-memory active/queue first so auto-dispatch sees idle project (0 in-progress).
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.clear();
            st.queue.clear();
        }
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(false),
            None,
            Some(true),
            Some(3),
            Some(300),
        )
        .unwrap();
        let ev1 = rt.evaluate_project_automations();
        assert_eq!(ev1["bugsDispatched"].as_array().unwrap().len(), 1);
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "evaluate_project_automations must reuse existing persistent tickets"
        );

        // Simulate full daemon restart: brand new KernelRuntime on the same `dir`!
        let rt_restarted = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let st_after_restart = rt_restarted.get_auto_dispatch_status_map();
        assert_eq!(st_after_restart[&proj_id]["phase"], "cooldown");
        assert!(
            st_after_restart[&proj_id]["cooldownRemainingSecs"].as_u64().unwrap_or(0) > 200,
            "persisted cooldown must survive daemon restart: {st_after_restart}"
        );
        let ev_after_restart = rt_restarted.evaluate_project_automations();
        assert_eq!(
            ev_after_restart["bugsDispatched"].as_array().unwrap().len(),
            0,
            "restarted daemon within persisted cooldown must NOT re-dispatch"
        );
        assert_eq!(
            rt_restarted.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "restarted daemon must NOT mint duplicate tickets"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restart_recovers_dispatched_in_progress_tickets_and_bugs_in_place_without_waking_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-restart-inplace-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let (proj_id, phase_b_bugs, phase_a_bugs, original_task_ids) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();

            let mut phase_b_bugs = Vec::new();
            for i in 1..=3 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Phase-B Bug #{i}"),
                        &format!("desc B{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                phase_b_bugs.push(b.bug_id);
            }
            let disp_b = rt
                .dispatch_bugs_to_implicit(&phase_b_bugs, "auto-dispatch")
                .expect("dispatch_bugs_to_implicit");
            assert_eq!(disp_b["dispatchedCount"], 3);
            let mut orig_tids = std::collections::HashMap::new();
            for item in disp_b["dispatched"].as_array().unwrap() {
                let bid = item["bugId"].as_str().unwrap().to_string();
                let tid = item["taskId"].as_str().unwrap().to_string();
                // Persist `task.started` so the journal snapshot reflects active execution before crash
                let mut m = std::collections::BTreeMap::new();
                m.insert("status".into(), Value::String("running".into()));
                let _ = rt
                    .store
                    .append(&rt.store.journal_path(&tid), "task.started", m);
                orig_tids.insert(bid, tid);
            }

            let mut phase_a_bugs = Vec::new();
            for i in 1..=2 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Phase-A Bug #{i}"),
                        &format!("desc A{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                phase_a_bugs.push(b.bug_id);
            }
            let disp_a = rt
                .dispatch_bugs_to_explicit(&phase_a_bugs, "user")
                .expect("dispatch_bugs_to_explicit");
            assert_eq!(disp_a["dispatchedCount"], 2);

            (proj_id, phase_b_bugs, phase_a_bugs, orig_tids)
        };

        // Full daemon restart (skip_recovery = false) on the same persisted `dir`
        let rt_restarted = KernelRuntime::new(make_cfg(), false);
        assert!(
            !rt_restarted.get_startup_inference_gate().paused,
            "single restart must not trigger storm gate"
        );
        assert!(
            !rt_restarted.is_project_explicit_session_live(&proj_id),
            "restart recovery must NOT wake Explicit Main Session to re-dispatch"
        );

        let tickets = rt_restarted.list_structured_tickets(Some(&proj_id));
        assert_eq!(tickets.len(), 5, "restart must preserve exact 5 tickets with 0 duplicates");

        // All 3 Phase-B tickets must keep their EXACT original linked_task_id and stay InProgress
        for bid in &phase_b_bugs {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("phase-b ticket");
            assert_eq!(
                tkt.status,
                ha_types::TicketStatus::InProgress,
                "phase-b ticket {} must stay InProgress after restart",
                tkt.ticket_id
            );
            assert_eq!(
                tkt.linked_task_id.as_deref(),
                original_task_ids.get(bid).map(String::as_str),
                "phase-b ticket {} must recover its EXACT original task in-place",
                tkt.ticket_id
            );
            let bug = rt_restarted.get_bug(bid).expect("phase-b bug");
            assert_eq!(
                bug.status,
                BugStatus::InProgress,
                "phase-b bug {bid} must remain InProgress after restart"
            );
        }

        // Phase-A tickets had NO persisted dedicated task before restart: passive framework MUST NOT
        // mechanically call `create_task` on boot; they remain persistent Open tickets untouched.
        for bid in &phase_a_bugs {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("phase-a ticket");
            assert_eq!(
                tkt.status,
                ha_types::TicketStatus::Open,
                "unbound phase-a ticket {} must stay Open without mechanical create_task on boot",
                tkt.ticket_id
            );
            assert!(
                tkt.linked_task_id
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true),
                "passive framework must NOT mechanically spawn a new task for unbound ticket {}",
                tkt.ticket_id
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn storm_gated_restart_preserves_in_progress_tickets_and_bugs_until_gate_resolved() {
        let dir = std::env::temp_dir().join(format!(
            "ha-storm-gate-preserve-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let (proj_id, bug_ids, original_task_ids) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();

            let mut bug_ids = Vec::new();
            for i in 1..=3 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Storm Bug #{i}"),
                        &format!("desc S{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                bug_ids.push(b.bug_id);
            }
            let disp = rt
                .dispatch_bugs_to_implicit(&bug_ids, "auto-dispatch")
                .expect("dispatch_bugs_to_implicit");
            assert_eq!(disp["dispatchedCount"], 3);
            let mut orig_tids = std::collections::HashMap::new();
            for item in disp["dispatched"].as_array().unwrap() {
                let bid = item["bugId"].as_str().unwrap().to_string();
                let tid = item["taskId"].as_str().unwrap().to_string();
                let mut m = std::collections::BTreeMap::new();
                m.insert("status".into(), Value::String("running".into()));
                let _ = rt
                    .store
                    .append(&rt.store.journal_path(&tid), "task.started", m);
                orig_tids.insert(bid, tid);
            }
            // Seed 10 recent startups so the next boot triggers the global restart-storm gate
            let now = chrono::Utc::now().timestamp();
            let recent: Vec<i64> = (1..=10).map(|i| now - i * 10).collect();
            ha_store::write_json_document(&dir.join("startup-history.json"), &recent).unwrap();
            (proj_id, bug_ids, orig_tids)
        };

        let rt_storm = KernelRuntime::new(make_cfg(), false);
        let gate = rt_storm.get_startup_inference_gate();
        assert!(gate.paused, "storm gate must pause inference");
        assert_eq!(gate.pending_task_ids.len(), 3);

        // Reconcile while storm-gated MUST NOT unlink tickets or demote bugs!
        let rec = rt_storm.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec["reconciledTickets"], 0, "storm-gated tickets must not be unlinked: {rec}");
        assert_eq!(rec["reconciledBugs"], 0, "storm-gated bugs must not be demoted: {rec}");

        let tickets = rt_storm.list_structured_tickets(Some(&proj_id));
        for bid in &bug_ids {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("storm ticket");
            assert_eq!(tkt.status, ha_types::TicketStatus::InProgress);
            assert_eq!(
                tkt.linked_task_id.as_deref(),
                original_task_ids.get(bid).map(String::as_str),
                "storm gate must preserve linked_task_id on {}",
                tkt.ticket_id
            );
            assert_eq!(
                rt_storm.get_bug(bid).unwrap().status,
                BugStatus::InProgress,
                "storm-gated bug {bid} must remain InProgress in list_bugs"
            );
        }

        // Resolving gate with allow_inference = true resumes those exact tasks in-place
        let resolved = rt_storm.resolve_startup_inference_gate(true);
        assert!(!resolved.paused);
        assert!(resolved.pending_task_ids.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_review_completed_tasks_anchors_by_bug_and_lists_unlinked_separately() {
        let dir = std::env::temp_dir().join(format!(
            "ha-batch-review-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "Board completed zones",
                "desc",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "tester",
            )
            .unwrap();
        let disp = rt
            .dispatch_bugs_to_implicit(&[bug.bug_id.clone()], "auto-dispatch")
            .unwrap();
        let linked_tid = disp["dispatched"][0]["taskId"]
            .as_str()
            .unwrap()
            .to_string();

        // Child task under linked_tid must also resolve to the same Bug/Feature anchor!
        let child_tid = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Child subtask under feature".into(),
                    directive: "subtask".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(linked_tid.clone()),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        // Unlinked standalone task (no Bug/Feature)
        let unlinked_tid = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Standalone ad-hoc task".into(),
                    directive: "quick check".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        assert_eq!(rt.resolve_bug_ids_for_task(&linked_tid), vec![bug.bug_id.clone()]);
        assert_eq!(rt.resolve_bug_ids_for_task(&child_tid), vec![bug.bug_id.clone()]);
        assert!(rt.resolve_bug_ids_for_task(&unlinked_tid).is_empty());

        let res = rt
            .batch_review_completed_tasks(&[linked_tid.clone(), child_tid.clone(), unlinked_tid.clone()], None)
            .unwrap();
        assert_eq!(res["ok"], true);
        // linked_tid + child_tid deduplicate into 1 bug-anchored review; unlinked_tid is listed separately!
        assert_eq!(res["bugAnchored"].as_array().unwrap().len(), 1);
        assert_eq!(res["bugAnchored"][0]["bugId"], bug.bug_id);
        assert_eq!(res["bugAnchored"][0]["taskIds"].as_array().unwrap().len(), 2);
        assert_eq!(res["unlinkedTasks"].as_array().unwrap().len(), 1);
        assert_eq!(res["unlinkedTasks"][0]["taskId"], unlinked_tid);
        assert_eq!(res["dispatchedCount"], 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
