use crate::{KernelRuntime, ProjectedTask};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::task_close_op;
use ha_types::{
    default_explicit_agent_for_project, is_global_project, ApprovalKind, CompressedCheckpoint,
    ImageAttachment, KernelError, PendingApproval, TaskSnapshot, TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

fn extract_ticket_id_from_text(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 4] == b"tkt-" {
            let mut end = i + 4;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_' | b'.'))
            {
                end += 1;
            }
            if end > i + 4 {
                let raw = &text[i..end];
                // Strip any sub-ticket suffix `.1` / `.2` to reach the root ticket key
                let root = raw.split('.').next().unwrap_or(raw);
                if root.len() > 4 {
                    return Some(root.to_string());
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    None
}

fn clean_ticket_display_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Ticket [") {
        if let Some(idx) = rest.find(']') {
            let after = rest[idx + 1..].trim();
            if !after.is_empty() {
                return after.to_string();
            }
        }
    }
    trimmed.to_string()
}

impl KernelRuntime {
    /// Resolve the canonical root lineage key & title for a task (root `ticket_id` if present
    /// on the task, any ancestor, or embedded `tkt-...` tag in title; otherwise root ancestor
    /// `task_id` via `parent_task_id` chain). Used both to group multi-item approvals under ONE
    /// Ticket in the Approval Inbox and to enforce single-chain deduplication.
    pub fn resolve_lineage_root_key(&self, snap: &TaskSnapshot) -> (String, String) {
        let mut discovered_tkt = snap
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.split('.').next().unwrap_or(s).to_string())
            .or_else(|| extract_ticket_id_from_text(&snap.title));

        let (root_task_id, root_task_title) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut cur = snap;
            let mut visited = HashSet::new();
            visited.insert(cur.task_id.clone());
            while let Some(pid) = cur.parent_task_id.as_deref() {
                if !visited.insert(pid.to_string()) {
                    break;
                }
                if let Some(parent) = st.tasks.get(pid) {
                    if discovered_tkt.is_none() {
                        discovered_tkt = parent
                            .ticket_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| s.split('.').next().unwrap_or(s).to_string())
                            .or_else(|| extract_ticket_id_from_text(&parent.title));
                    }
                    cur = parent;
                } else {
                    break;
                }
            }
            (cur.task_id.clone(), cur.title.clone())
        };

        if let Some(start_tkt_id) = discovered_tkt {
            let tickets = self.list_structured_tickets(None);
            let by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> = tickets
                .iter()
                .map(|t| (t.ticket_id.as_str(), t))
                .collect();
            let mut cur_id: &str = start_tkt_id.as_str();
            let mut root_id = start_tkt_id.clone();
            let mut root_title = clean_ticket_display_title(&root_task_title);
            let mut seen = HashSet::new();
            while seen.insert(cur_id.to_string()) {
                if let Some(rec) = by_id.get(cur_id) {
                    root_id = rec.ticket_id.clone();
                    root_title = clean_ticket_display_title(&rec.title);
                    if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                        cur_id = parent_tkt;
                        continue;
                    }
                }
                break;
            }
            return (root_id, root_title);
        }
        (root_task_id, clean_ticket_display_title(&root_task_title))
    }

    /// Resolve the SOLE legal target for an Implicit Agent's `ask.agent` call:
    /// the immediate upstream agent that dispatched/issued this ticket or task (never `user`).
    pub fn resolve_ticket_issuer(&self, snap: &TaskSnapshot) -> String {
        if let Some(tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            if let Some(rec) = tickets.iter().find(|t| t.ticket_id == tkt_id) {
                let from = rec.from_agent_key.trim();
                if !from.is_empty() && from != "user" {
                    return from.to_string();
                }
            }
        }
        if let Some(parent_id) = snap.parent_task_id.as_deref() {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(parent) = st.tasks.get(parent_id) {
                if let Some(ak) = parent
                    .agent_key
                    .as_deref()
                    .or(parent.current_owner.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "user")
                {
                    return ak.to_string();
                }
            }
        }
        if let Some(creator) = snap
            .creator_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "user")
        {
            return creator.to_string();
        }
        self.resolve_origin_initiator(snap)
    }

    /// Walk up the Ticket lineage (`ticket_id` -> `parent_ticket_id` -> root `from_agent_key`)
    /// and `parent_task_id` chain to find the true root user-facing Explicit/CEO Agent:
    /// - If the ticket originated from CEO (`gp-mvp:ceo`), ALL user interaction & approval routes to CEO.
    /// - If the ticket originated from a project's Explicit Agent, ALL user interaction routes to that Explicit Agent.
    /// - Non-explicit agents (`:implicit` / `:memory`) NEVER interact directly with the user.
    pub fn resolve_origin_initiator(&self, snap: &TaskSnapshot) -> String {
        let normalize_to_explicit = |agent: &str| -> String {
            let trimmed = agent.trim();
            if trimmed.is_empty() || trimmed == "user" {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
            if ha_types::is_ceo_agent(trimmed) {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
            match ha_types::ConsoleAgentRole::from_agent_key(trimmed) {
                ha_types::ConsoleAgentRole::Ceo => DEFAULT_CEO_AGENT_KEY.to_string(),
                ha_types::ConsoleAgentRole::Explicit => trimmed.to_string(),
                ha_types::ConsoleAgentRole::Implicit | ha_types::ConsoleAgentRole::Memory => {
                    let pid = ha_types::project_id_from_agent_key(trimmed);
                    if pid.is_empty() || is_global_project(pid) {
                        DEFAULT_CEO_AGENT_KEY.to_string()
                    } else {
                        default_explicit_agent_for_project(pid)
                    }
                }
            }
        };

        // 1) First check hierarchical Ticket lineage (works seamlessly across cross-project boundaries!)
        if let Some(start_tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            let by_id: std::collections::HashMap<&str, &ha_types::TicketRecord> = tickets
                .iter()
                .map(|t| (t.ticket_id.as_str(), t))
                .collect();
            let mut cur_id = start_tkt_id;
            let mut root_from: Option<&str> = None;
            let mut seen = HashSet::new();
            while seen.insert(cur_id.to_string()) {
                if let Some(rec) = by_id.get(cur_id) {
                    root_from = Some(rec.from_agent_key.as_str());
                    if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                        cur_id = parent_tkt;
                        continue;
                    }
                }
                break;
            }
            if let Some(from_k) = root_from {
                if !from_k.trim().is_empty() && from_k != "user" {
                    return normalize_to_explicit(from_k);
                }
            }
            if start_tkt_id.starts_with("tkt-ceo-") {
                return DEFAULT_CEO_AGENT_KEY.to_string();
            }
        }

        // 2) Fallback: walk `parent_task_id` chain
        let st = self.read_state();
        let mut cur = snap;
        let mut visited = HashSet::new();
        visited.insert(cur.task_id.clone());
        while let Some(pid) = cur.parent_task_id.as_deref() {
            if !visited.insert(pid.to_string()) {
                break;
            }
            if let Some(parent) = st.tasks.get(pid) {
                cur = parent;
            } else {
                break;
            }
        }
        for candidate in [
            cur.creator_id.as_deref(),
            cur.manager_id.as_deref(),
            cur.agent_key.as_deref(),
            cur.current_owner.as_deref(),
        ] {
            if let Some(c) = candidate {
                let c = c.trim();
                if !c.is_empty() && c != "user" {
                    return normalize_to_explicit(c);
                }
            }
        }
        if let Some(proj) = cur.project_id.as_deref() {
            return default_explicit_agent_for_project(proj);
        }
        DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Build layered upward escalation chain from requester -> parent layer(s) -> origin initiator -> human.
    pub fn build_escalation_chain(
        &self,
        snap: &TaskSnapshot,
        requested_by: &str,
        kind: &ApprovalKind,
    ) -> (Vec<String>, String, String, bool) {
        let origin = self.resolve_origin_initiator(snap);
        let mut chain: Vec<String> = Vec::new();
        let mut push_uniq = |s: String| {
            if !s.is_empty() && !chain.contains(&s) {
                chain.push(s);
            }
        };

        push_uniq(requested_by.to_string());
        if ha_types::ConsoleAgentRole::from_agent_key(requested_by) == ha_types::ConsoleAgentRole::Implicit {
            push_uniq(ha_types::sibling_agent_key(requested_by, ha_types::ConsoleAgentRole::Explicit));
        } else if let Some(proj) = snap.project_id.as_deref() {
            if !is_global_project(proj) {
                push_uniq(ha_types::default_explicit_agent_for_project(proj));
            }
        }
        push_uniq(origin.clone());
        if origin != DEFAULT_CEO_AGENT_KEY {
            push_uniq(DEFAULT_CEO_AGENT_KEY.to_string());
        }
        push_uniq("human".to_string());

        // Explicit-First Approval Law (NEVER bypass Explicit/CEO straight to human):
        // - When a non-explicit agent (Implicit / Sub-Agent / Memory) calls `permission.request`
        //   or `ask.agent`, the request routes FIRST to its Explicit Manager / CEO with
        //   `requires_human = false` so Explicit/CEO decides autonomously under Turbo mode.
        // - Only when Explicit/CEO directly asks the user (`ask.user` / `permission.request`) or
        //   explicitly escalates via `approval.escalate` does `requires_human` become `true`.
        let requester_role = ha_types::ConsoleAgentRole::from_agent_key(requested_by);
        let is_explicit_or_ceo = matches!(
            requester_role,
            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
        );
        let (current_approver, requires_human) = if is_explicit_or_ceo {
            match kind {
                ApprovalKind::Permission => {
                    if origin == DEFAULT_CEO_AGENT_KEY {
                        (DEFAULT_CEO_AGENT_KEY.to_string(), true)
                    } else {
                        (origin.clone(), true)
                    }
                }
                ApprovalKind::Feedback => (origin.clone(), true),
            }
        } else {
            let manager_target = if ha_types::ConsoleAgentRole::from_agent_key(&origin)
                == ha_types::ConsoleAgentRole::Explicit
                || origin == DEFAULT_CEO_AGENT_KEY
            {
                origin.clone()
            } else if ha_types::ConsoleAgentRole::from_agent_key(requested_by)
                == ha_types::ConsoleAgentRole::Implicit
            {
                ha_types::sibling_agent_key(requested_by, ha_types::ConsoleAgentRole::Explicit)
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            };
            (manager_target, false)
        };
        (chain, origin, current_approver, requires_human)
    }

    /// Escalate a blocked or waiting task up the initiation chain so the initiator & human can see and act on it.
    pub fn escalate_task_blocked(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        self.escalate_task_blocked_with_options(task_id, kind, reason, &[], requested_by)
    }

    /// Escalate a blocked or waiting task with optional clickable user-choice options (for `ask.user`).
    pub fn escalate_task_blocked_with_options(
        self: &Arc<Self>,
        task_id: &str,
        kind: ApprovalKind,
        reason: &str,
        options: &[String],
        requested_by: &str,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

        // Single-Role-Per-Chain Approval Invariant:
        // On the same Ticket / task lineage chain, two different roles are NEVER allowed to
        // hold concurrent pending approval requests. Multiple approval items in the same ticket
        // must come from the same requester role.
        let (my_root_key, _) = self.resolve_lineage_root_key(&snap);
        let my_role = ha_types::ConsoleAgentRole::from_agent_key(requested_by);
        let active_others: Vec<TaskSnapshot> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.task_id != task_id
                        && matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked)
                })
                .cloned()
                .collect()
        };
        for other in active_others {
            let (other_root_key, _) = self.resolve_lineage_root_key(&other);
            if other_root_key == my_root_key {
                if let Some(existing_ap) = other.pending_approval.as_ref() {
                    let existing_role =
                        ha_types::ConsoleAgentRole::from_agent_key(&existing_ap.requested_by);
                    if existing_role != my_role || existing_ap.requested_by != requested_by {
                        return Err(KernelError::Invalid(format!(
                            "单链单审批红线：同一 Ticket/任务链条（{}）上已有来自 {} 的待审批请求，同一链条不允许不同角色或跨作用域重复发起审批。",
                            my_root_key, existing_ap.requested_by
                        )));
                    }
                }
            }
        }

        let (chain, origin_initiator, current_approver, requires_human) =
            self.build_escalation_chain(&snap, requested_by, &kind);

        let approval = PendingApproval {
            approval_id: format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            kind: kind.clone(),
            reason: reason.to_string(),
            requested_by: requested_by.to_string(),
            origin_initiator: origin_initiator.clone(),
            current_approver: current_approver.clone(),
            escalation_chain: chain,
            requires_human,
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let normalized_options: Vec<String> = if kind == ApprovalKind::Feedback {
            let mut opts: Vec<String> = Vec::new();
            for raw in options {
                let s = raw.trim();
                if !s.is_empty() && !opts.iter().any(|x| x == s) {
                    opts.push(s.to_string());
                }
            }
            if opts.is_empty() {
                opts.extend([
                    "确认并继续".to_string(),
                    "需要调整方案".to_string(),
                    "暂停或关闭该任务".to_string(),
                ]);
            }
            let has_custom = opts
                .last()
                .map(|s| s.contains("自定义") || s.starts_with("其他"))
                .unwrap_or(false);
            if !has_custom {
                opts.push("其他（自定义补充说明）".to_string());
            }
            opts
        } else {
            options
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };

        let mut m = BTreeMap::new();
        m.insert("reason".into(), Value::String(reason.to_string()));
        m.insert("question".into(), Value::String(reason.to_string()));
        m.insert("askedBy".into(), Value::String(requested_by.to_string()));
        m.insert("proxyAgent".into(), Value::String(current_approver.clone()));
        if !normalized_options.is_empty() {
            let opt_vals: Vec<Value> = normalized_options
                .iter()
                .map(|s| json!({ "label": s }))
                .collect();
            if !opt_vals.is_empty() {
                m.insert("options".into(), Value::Array(opt_vals));
            }
        }
        if let Ok(v) = serde_json::to_value(&approval) {
            m.insert("approval".into(), v);
        }

        let event_kind = match kind {
            ApprovalKind::Permission => "task.blocked",
            ApprovalKind::Feedback => "task.waiting",
        };
        self.store
            .append(&self.store.journal_path(task_id), event_kind, m)?;

        let tx_opt = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(task_id);
            st.queue.retain(|id| id != task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = tx_opt {
            let _ = tx.send(true);
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }

        let opts_suffix = if !normalized_options.is_empty() {
            format!("\n可选操作：{}", normalized_options.join(" / "))
        } else {
            String::new()
        };
        let notice = match kind {
            ApprovalKind::Permission => {
                format!("任务「{}」({task_id}) 权限受阻待审批：{reason}{opts_suffix}", snap.title)
            }
            ApprovalKind::Feedback => {
                format!("任务「{}」({task_id}) 等待确认/验收：{reason}{opts_suffix}", snap.title)
            }
        };
        if requires_human {
            self.append_chat("assistant", &notice, Some(&origin_initiator), Some(task_id), &[]);
        } else {
            // Explicit-First Triage: route strictly to Explicit/CEO inbox & wakeup task —
            // never dump internal routing chatter into the human chat stream.
            let _ = self.send_agent_comm(
                requested_by,
                &current_approver,
                "下游请示待显式自主裁决",
                &notice,
            );
            self.wake_manager_for_approval_triage(
                &snap,
                &current_approver,
                requested_by,
                reason,
                &opts_suffix,
            );
        }
        if requires_human && kind == ApprovalKind::Permission && current_approver != "human" {
            let _ = self.send_agent_comm(
                requested_by,
                &current_approver,
                "任务受阻交回待确认",
                &notice,
            );
        }
        self.broadcast_update(
            "task.escalation",
            json!({
                "taskId": task_id,
                "originInitiator": origin_initiator,
                "currentApprover": current_approver,
                "approval": approval,
            }),
        );
        Ok(self.get_task(task_id).unwrap())
    }

    /// Wake the Explicit Agent / CEO (`manager_key`) via single-runtime coalescing to decide on a
    /// downstream `permission.request` / `ask.agent` autonomously without bothering the human.
    fn wake_manager_for_approval_triage(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        manager_key: &str,
        requested_by: &str,
        reason: &str,
        opts_suffix: &str,
    ) {
        let is_turbo = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.sandbox_mode == ha_types::SandboxMode::Turbo
        };
        let mode_hint = if is_turbo {
            "当前为 Turbo 自动授权模式：常规项目内操作（git commit / push / PR / 合并、关闭项目任务与 Ticket、清理自有已合并 worktree/分支、构建测试与本地重启等）均已默认授权，请直接自主裁决并调用 `approval.approve` 放行，或调用 `approval.reject` / `task.close` 收口，严禁打扰用户。仅当涉及危险文件删除、危险系统目录操作、批量/全量移除等高危破坏性命令，或超出项目授权边界时，才调用 `approval.escalate` 上报人类审批。"
        } else {
            "请先核查该请示是否在你的项目裁决权限内：属于常规调度/收口的请直接调用 `approval.approve` / `approval.reject` / `task.close`；确实需要用户拍板的再调用 `approval.escalate` 上报人类审批。"
        };
        let directive = format!(
            "[下游请示 · 显式 Manager 自主裁决]\n下游 `{requested_by}` 对任务「{}」（`{}`）发起请示/审批：\n{reason}{opts_suffix}\n\n{mode_hint}\n\n可执行工具：\n- 批准并继续：`approval.approve(taskId=\"{}\", note=\"...\")`\n- 拒绝并关闭：`approval.reject(taskId=\"{}\", note=\"...\")`\n- 确实超权需人类拍板：`approval.escalate(taskId=\"{}\", note=\"...\")`",
            snap.title, snap.task_id, snap.task_id, snap.task_id, snap.task_id
        );

        let target_role = ha_types::ConsoleAgentRole::from_agent_key(manager_key);
        if !matches!(
            target_role,
            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
        ) {
            return;
        }
        // Single-Runtime Explicit/CEO Coalescing: if manager already has a live runtime task,
        // inject `task.input` instead of spawning extra runtimes.
        let existing_live = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .find(|t| {
                    !t.archived
                        && t.task_id != snap.task_id
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                        )
                        && (t.current_owner.as_deref() == Some(manager_key)
                            || t.agent_key.as_deref() == Some(manager_key))
                })
                .map(|t| t.task_id.clone())
        };
        if let Some(existing_tid) = existing_live {
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(directive));
            let _ = self
                .store
                .append(&self.store.journal_path(&existing_tid), "task.input", inp);
            return;
        }
        let target_proj = if manager_key == DEFAULT_CEO_AGENT_KEY {
            Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string())
        } else {
            let p = ha_types::project_id_from_agent_key(manager_key);
            if p.is_empty() {
                snap.project_id.clone()
            } else {
                Some(p.to_string())
            }
        };
        let target_cwd = target_proj
            .as_deref()
            .and_then(|pid| self.find_project_cwd(pid))
            .or_else(|| snap.workspace_cwd.clone());
        let _ = self.create_task(
            crate::TaskCreateInput {
                title: format!("自主裁决请示：{}", snap.title),
                directive,
                workspace_cwd: target_cwd,
                project_id: target_proj,
                agent_key: Some(manager_key.to_string()),
                creator_id: Some(requested_by.to_string()),
                provider_id: None,
                parent_task_id: None,
                subagent_role: None,
                write_scope: Vec::new(),
                depends_on: Vec::new(),
                ticket_id: snap.ticket_id.clone(),
                images: Vec::new(),
                ..Default::default()
            },
            true,
        );
    }

    /// Prunes any `depends_on` entries whose upstream task is already `Failed` or `Stopped`
    /// once a human or authorized approver explicitly approves/continues or steers the task.
    /// Without this waiver, `drain_queue()` would immediately re-escalate the task back to
    /// `Waiting` on the same millisecond.
    pub(crate) fn waive_failed_depends_on(&self, task_id: &str, reason: &str) -> Vec<String> {
        let (failed_deps, remaining_deps) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let Some(snap) = st.tasks.get(task_id) else {
                return Vec::new();
            };
            if snap.depends_on.is_empty() {
                return Vec::new();
            }
            let mut failed = Vec::new();
            let mut remaining = Vec::new();
            for dep_id in &snap.depends_on {
                let is_failed = st
                    .tasks
                    .get(dep_id)
                    .map(|d| matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped))
                    .unwrap_or(false);
                if is_failed {
                    failed.push(dep_id.clone());
                } else {
                    remaining.push(dep_id.clone());
                }
            }
            (failed, remaining)
        };
        if failed_deps.is_empty() {
            return Vec::new();
        }
        let mut upd = BTreeMap::new();
        upd.insert(
            "dependsOn".into(),
            Value::Array(remaining_deps.into_iter().map(Value::String).collect()),
        );
        upd.insert(
            "progressNote".into(),
            Value::String(format!(
                "已豁免失败/停止的上游依赖（{}）：{}",
                failed_deps.join(", "),
                reason.chars().take(100).collect::<String>()
            )),
        );
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.updated", upd);
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }
        failed_deps
    }

    /// Resolve a pending approval or escalation:
    /// - `approve`: grant permission / feedback and resume execution on the same taskId.
    /// - `reject`: mark task as `failed` and close it (`stage = closed`), releasing any lease.
    /// - `escalate`: bump `current_approver` to the next layer in `escalation_chain` (up to `human`).
    pub async fn resolve_task_approval(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        self.resolve_task_approval_with_images(task_id, decision, actor, note, Vec::new())
            .await
    }

    pub(crate) async fn resolve_task_approval_with_images(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<ProjectedTask, KernelError> {
        let snap = self
            .state
            .read()
            .unwrap()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

        let norm = decision.trim().to_ascii_lowercase();
        let actor_label = if actor.trim().is_empty() {
            "human"
        } else {
            actor.trim()
        };

        if norm == "escalate" {
            let existing = snap.pending_approval.clone();
            let reason = note
                .filter(|n| !n.trim().is_empty())
                .map(ToString::to_string)
                .or_else(|| existing.as_ref().map(|a| a.reason.clone()))
                .or_else(|| snap.waiting_question.clone())
                .unwrap_or_else(|| "上一层无审批权限，继续上报人类审批".to_string());
            let mut next_approval = existing.unwrap_or_else(|| {
                let (chain, origin, approver, req_human) =
                    self.build_escalation_chain(&snap, actor_label, &ApprovalKind::Permission);
                PendingApproval {
                    approval_id: format!(
                        "apr-{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..8]
                    ),
                    kind: ApprovalKind::Permission,
                    reason: reason.clone(),
                    requested_by: snap
                        .current_owner
                        .clone()
                        .unwrap_or_else(|| actor_label.to_string()),
                    origin_initiator: origin,
                    current_approver: approver,
                    escalation_chain: chain,
                    requires_human: req_human,
                    created_at: chrono::Utc::now().to_rfc3339(),
                }
            });
            let actor_role = ha_types::ConsoleAgentRole::from_agent_key(actor_label);
            let is_actor_manager = matches!(
                actor_role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            );
            if is_actor_manager && next_approval.current_approver == actor_label {
                // Explicit/CEO explicitly escalated an out-of-authority / dangerous action to human.
                next_approval.current_approver = "human".to_string();
            } else if let Some(pos) = next_approval
                .escalation_chain
                .iter()
                .position(|x| x == &next_approval.current_approver)
            {
                if let Some(next_layer) = next_approval.escalation_chain.get(pos + 1) {
                    next_approval.current_approver = next_layer.clone();
                } else {
                    next_approval.current_approver = "human".to_string();
                }
            } else {
                next_approval.current_approver = "human".to_string();
            }
            next_approval.requires_human = next_approval.current_approver == "human"
                || next_approval.current_approver == DEFAULT_CEO_AGENT_KEY;

            let mut m = BTreeMap::new();
            m.insert("reason".into(), Value::String(reason.clone()));
            m.insert(
                "proxyAgent".into(),
                Value::String(next_approval.origin_initiator.clone()),
            );
            if let Ok(v) = serde_json::to_value(&next_approval) {
                m.insert("approval".into(), v);
            }
            self.store
                .append(&self.store.journal_path(task_id), "task.blocked", m)?;
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.state
                    .write()
                    .unwrap()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            if next_approval.requires_human {
                let notice = format!(
                    "任务「{}」({task_id}) 已由 {actor_label} 上报人类审批：{reason}",
                    snap.title
                );
                self.append_chat(
                    "assistant",
                    &notice,
                    Some(&next_approval.origin_initiator),
                    Some(task_id),
                    &[],
                );
            }
            self.broadcast_update("task.escalation", json!({ "taskId": task_id }));
            return Ok(self.get_task(task_id).unwrap());
        }

        if norm == "reject" || norm == "rejected" {
            let reject_reason = note
                .filter(|n| !n.trim().is_empty())
                .map(|n| format!("审批被 {actor_label} 明确拒绝：{n}"))
                .unwrap_or_else(|| format!("审批被 {actor_label} 明确拒绝，任务执行失败并关闭"));

            let tx_opt = {
                let mut st = self.write_state();
                st.active.remove(task_id);
                st.queue.retain(|id| id != task_id);
                st.abort_txs.remove(task_id)
            };
            if let Some(tx) = tx_opt {
                let _ = tx.send(true);
            }

            let mut rm = BTreeMap::new();
            rm.insert("decision".into(), Value::String("rejected".into()));
            rm.insert("actor".into(), Value::String(actor_label.to_string()));
            rm.insert("note".into(), Value::String(reject_reason.clone()));
            self.store
                .append(&self.store.journal_path(task_id), "task.approval_resolved", rm)?;

            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: "failed".into(),
                    summary: reject_reason.clone(),
                    turn_count: snap.turn_count,
                    compressed: Some(CompressedCheckpoint {
                        summary: reject_reason.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some("审批被明确拒绝".into()),
                        result: Some(reject_reason.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            let _ = task_close_op(
                &self.store,
                task_id,
                "admin",
                &[],
                "failed",
                Some(&reject_reason),
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.state
                    .write()
                    .unwrap()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            let origin = snap
                .pending_approval
                .as_ref()
                .map(|a| a.origin_initiator.clone())
                .unwrap_or_else(|| self.resolve_origin_initiator(&snap));
            self.append_chat(
                "system",
                &format!("任务「{}」({task_id}) 已关闭：{reject_reason}", snap.title),
                Some(&origin),
                Some(task_id),
                &[],
            );
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": task_id, "decision": "rejected" }),
            );
            self.notify_dag_reevaluation(task_id, "approval_rejected");
            let _ = self.inspect_task_anomalies();
            self.drain_queue();
            return Ok(self.get_task(task_id).unwrap());
        }

        if norm == "approve" || norm == "approved" {
            let approve_note = note
                .filter(|n| !n.trim().is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("已由 {actor_label} 审批通过，继续执行"));

            let mut am = BTreeMap::new();
            am.insert("decision".into(), Value::String("approved".into()));
            am.insert("actor".into(), Value::String(actor_label.to_string()));
            am.insert("note".into(), Value::String(approve_note.clone()));
            self.store
                .append(&self.store.journal_path(task_id), "task.approval_resolved", am)?;

            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(approve_note.clone()));
            if !images.is_empty() {
                if let Ok(v) = serde_json::to_value(&images) {
                    inp.insert("images".into(), v);
                }
            }
            self.store
                .append(&self.store.journal_path(task_id), "task.input", inp)?;
            let _ = self.waive_failed_depends_on(task_id, &approve_note);

            if self.config.provider_mode == "fake" {
                let summary = format!("审批通过后已完成任务：{approve_note}");
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(snap.title.clone()),
                            process: Some(format!("经 {actor_label} 审批放行后完成")),
                            result: Some(summary.clone()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                );
                let _ = task_close_op(
                    &self.store,
                    task_id,
                    "admin",
                    &[],
                    "succeeded",
                    Some(&summary),
                );
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.state
                        .write()
                        .unwrap()
                        .tasks
                        .insert(task_id.to_string(), rebuilt);
                }
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "approved" }),
                );
                self.notify_dag_reevaluation(task_id, "approval_approved");
                let _ = self.inspect_task_anomalies();
                self.drain_queue();
                return Ok(self.get_task(task_id).unwrap());
            }

            // Restore execution ownership back to the task's executor (`agent_key`, e.g. `:implicit`)
            // when approval was held by an upstream approver (`:explicit` / `:ceo`), so the resumed
            // implicit task never stalls in the queue behind Explicit Agent's single-runtime lock.
            if let Some(exec_key) = snap.agent_key.as_deref() {
                let cur_owner = snap.current_owner.as_deref().unwrap_or("");
                if !exec_key.trim().is_empty()
                    && cur_owner != exec_key
                    && ha_types::ConsoleAgentRole::from_agent_key(exec_key)
                        == ha_types::ConsoleAgentRole::Implicit
                {
                    let cur_epoch = self
                        .store
                        .rebuild_task_snapshot(task_id)
                        .map(|s| s.owner_epoch)
                        .unwrap_or(snap.owner_epoch);
                    let _ = ha_operators::task_ops::task_handoff_op(
                        &self.store,
                        task_id,
                        if cur_owner.is_empty() { actor_label } else { cur_owner },
                        exec_key,
                        cur_epoch,
                        ha_types::TaskStage::Executing,
                        Some("approval_approved_return_to_executor"),
                        Some(&approve_note),
                    );
                }
            }

            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.state
                    .write()
                    .unwrap()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            self.enqueue(task_id)?;
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": task_id, "decision": "approved" }),
            );
            return Ok(self.get_task(task_id).unwrap());
        }

        Err(KernelError::Invalid(format!(
            "unsupported approval decision: {decision} (expected approve, reject, or escalate)"
        )))
    }

    /// List all blocked/waiting tasks awaiting approval or feedback visible to `agent_key`
    /// (including tasks initiated by `agent_key` even if delegated to a child agent/project).
    pub fn list_pending_approvals_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        let all = self.list_tasks(None);
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let is_ceo = ha_types::is_ceo_agent(key);
        let proj_prefix = ha_types::project_id_from_agent_key(key);
        all.into_iter()
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Blocked | TaskStatus::Waiting))
            .filter(|t| {
                if is_ceo {
                    return true;
                }
                if let Some(ap) = t.snapshot.pending_approval.as_ref() {
                    if ap.origin_initiator == key
                        || ap.current_approver == key
                        || ap.escalation_chain.iter().any(|layer| layer == key)
                    {
                        return true;
                    }
                }
                if ha_types::ConsoleAgentRole::from_agent_key(key) == ha_types::ConsoleAgentRole::Explicit
                    && !proj_prefix.is_empty()
                {
                    return self.task_belongs_to_project(&t.snapshot, proj_prefix);
                }
                t.snapshot.agent_key.as_deref() == Some(key)
                    || t.snapshot.current_owner.as_deref() == Some(key)
                    || t.snapshot.creator_id.as_deref() == Some(key)
            })
            .collect()
    }

    /// Unified Email-Style Approval Inbox:
    /// Groups all pending approvals across all projects by canonical Project/Workspace name ->
    /// canonical root Ticket (deduplicating cross-project CEO + project restart escalations
    /// for the same Ticket) and clearly shows who issued the Ticket (`issuedBy`).
    pub fn list_approval_inbox(&self) -> Value {
        let pending_tasks: Vec<ProjectedTask> = self
            .list_tasks(None)
            .into_iter()
            .filter(|t| !t.snapshot.archived)
            .filter(|t| {
                let is_mem = t
                    .snapshot
                    .agent_key
                    .as_deref()
                    .map(|k| ha_types::ConsoleAgentRole::from_agent_key(k) == ha_types::ConsoleAgentRole::Memory)
                    .unwrap_or(false)
                    || t.snapshot.creator_id.as_deref() == Some("framework-memory-auditor");
                !is_mem
            })
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Blocked | TaskStatus::Waiting))
            // Provider/runtime errors without an explicit approval or question are errors,
            // NEVER human approvals (they trigger failover or escalate as errors to parent/issuer).
            .filter(|t| {
                !(t.snapshot.error.is_some()
                    && t.snapshot.pending_approval.is_none()
                    && t.snapshot.waiting_question.is_none()
                    && t.snapshot.pending_ask.is_none())
            })
            // Only surface approvals that genuinely require human approval (`requires_human != false`).
            // Internal Implicit -> Explicit/CEO triage requests stay with Explicit/CEO and do NOT
            // disturb the human Approval Inbox.
            .filter(|t| {
                t.snapshot
                    .pending_approval
                    .as_ref()
                    .map(|a| a.requires_human)
                    .unwrap_or(true)
            })
            .collect();

        // Prefer human-readable Workspace name (e.g. `routecodex`, `humanagent`, `全局 MVP 总控`)
        // over truncated auto-generated project titles or raw `proj--...` IDs.
        let (proj_names, registered_projs): (
            std::collections::HashMap<String, String>,
            HashSet<String>,
        ) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut names = std::collections::HashMap::new();
            let mut reg = HashSet::new();
            for p in &st.workspaces.global_projects {
                names.insert(p.id.clone(), p.name.clone());
                reg.insert(p.id.clone());
            }
            for w in &st.workspaces.workspaces {
                for p in &w.projects {
                    let display = if !w.name.trim().is_empty() {
                        w.name.clone()
                    } else {
                        p.name.clone()
                    };
                    names.insert(p.id.clone(), display);
                    reg.insert(p.id.clone());
                }
            }
            (names, reg)
        };

        let tickets_by_id: std::collections::HashMap<String, ha_types::TicketRecord> = self
            .list_structured_tickets(None)
            .into_iter()
            .map(|t| (t.ticket_id.clone(), t))
            .collect();

        let format_agent_readable = |agent_key: &str| -> String {
            let trimmed = agent_key.trim();
            if trimmed.is_empty() || trimmed == "user" {
                return "用户".to_string();
            }
            if ha_types::is_ceo_agent(trimmed) {
                return "CEO（全局总控）".to_string();
            }
            let pid = ha_types::project_id_from_agent_key(trimmed);
            let pname = proj_names
                .get(pid)
                .cloned()
                .unwrap_or_else(|| if ha_types::is_global_project(pid) { "全局总控".to_string() } else { "项目".to_string() });
            match ha_types::ConsoleAgentRole::from_agent_key(trimmed) {
                ha_types::ConsoleAgentRole::Ceo => "CEO（全局总控）".to_string(),
                ha_types::ConsoleAgentRole::Explicit => format!("{pname} · 显式 Agent"),
                ha_types::ConsoleAgentRole::Implicit => format!("{pname} · 隐式 Agent"),
                ha_types::ConsoleAgentRole::Memory => format!("{pname} · 记忆 Agent"),
            }
        };

        struct TicketGroupAcc {
            ticket_key: String,
            ticket_title: String,
            project_id: String,
            project_name: String,
            issued_by: String,
            issued_by_label: String,
            requested_by: String,
            requested_by_label: String,
            origin_initiator: String,
            created_at: String,
            items: Vec<Value>,
        }

        let mut by_ticket: BTreeMap<String, TicketGroupAcc> = BTreeMap::new();
        for pt in pending_tasks {
            let s = &pt.snapshot;
            let (ticket_key, ticket_title) = self.resolve_lineage_root_key(s);
            let canonical_tkt = tickets_by_id.get(&ticket_key);

            // Resolve canonical target project (prefer registered project from TicketRecord or task)
            let raw_proj = canonical_tkt
                .map(|r| r.project_id.clone())
                .filter(|p| registered_projs.contains(p))
                .or_else(|| {
                    s.project_id
                        .clone()
                        .filter(|p| registered_projs.contains(p))
                })
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
            let proj_name = proj_names
                .get(&raw_proj)
                .cloned()
                .unwrap_or_else(|| "全局 MVP 总控".to_string());

            let ap = s.pending_approval.as_ref();
            let requested_by = ap
                .map(|a| a.requested_by.clone())
                .or_else(|| s.agent_key.clone())
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
            let origin_initiator = ap
                .map(|a| a.origin_initiator.clone())
                .unwrap_or_else(|| self.resolve_origin_initiator(s));
            let issued_by = canonical_tkt
                .map(|r| r.from_agent_key.clone())
                .filter(|k| !k.trim().is_empty())
                .unwrap_or_else(|| origin_initiator.clone());
            let issued_by_label = format_agent_readable(&issued_by);
            let requested_by_label = format_agent_readable(&requested_by);
            let created_at = ap
                .map(|a| a.created_at.clone())
                .unwrap_or_else(|| s.updated_at.clone());
            let reason = ap
                .map(|a| a.reason.clone())
                .or_else(|| s.waiting_question.clone())
                .unwrap_or_else(|| s.title.clone());
            let options: Vec<String> = s
                .pending_ask
                .as_ref()
                .map(|pa| pa.options.iter().map(|o| o.label.clone()).collect())
                .unwrap_or_default();
            let kind_str = ap
                .map(|a| match a.kind {
                    ApprovalKind::Permission => "permission",
                    ApprovalKind::Feedback => "feedback",
                })
                .unwrap_or("feedback");
            let kind_label = if kind_str == "permission" {
                "权限审批"
            } else if !options.is_empty() {
                "方案裁决（多选）"
            } else {
                "信息补充 / 确认"
            };
            let role_label = match s.subagent_role {
                Some(ha_types::SubagentRole::Planner) => Some("Planner（规划）"),
                Some(ha_types::SubagentRole::Worker) => Some("Worker（执行）"),
                Some(ha_types::SubagentRole::Reviewer) => Some("Reviewer（审查）"),
                None => None,
            };
            let directive_summary: String = s.directive.trim().chars().take(240).collect();
            let item_val = json!({
                "taskId": s.task_id,
                "approvalId": ap.map(|a| a.approval_id.clone()).unwrap_or_else(|| format!("ask-{}", s.task_id)),
                "kind": ap.map(|a| json!(a.kind)).unwrap_or_else(|| json!("feedback")),
                "kindLabel": kind_label,
                "subagentRoleLabel": role_label,
                "directiveSummary": directive_summary,
                "workspaceCwd": s.workspace_cwd,
                "status": s.status,
                "title": s.title,
                "reason": reason,
                "options": options,
                "requestedBy": requested_by,
                "requestedByLabel": requested_by_label,
                "createdAt": created_at,
            });
            let acc = by_ticket.entry(ticket_key.clone()).or_insert_with(|| TicketGroupAcc {
                ticket_key: ticket_key.clone(),
                ticket_title: ticket_title.clone(),
                project_id: raw_proj.clone(),
                project_name: proj_name.clone(),
                issued_by: issued_by.clone(),
                issued_by_label: issued_by_label.clone(),
                requested_by: requested_by.clone(),
                requested_by_label: requested_by_label.clone(),
                origin_initiator: origin_initiator.clone(),
                created_at: created_at.clone(),
                items: Vec::new(),
            });
            if created_at > acc.created_at {
                acc.created_at = created_at;
            }
            acc.items.push(item_val);
        }

        let mut ticket_list: Vec<Value> = by_ticket
            .into_values()
            .map(|g| {
                json!({
                    "ticketKey": g.ticket_key,
                    "ticketTitle": g.ticket_title,
                    "projectId": g.project_id,
                    "projectName": g.project_name,
                    "issuedBy": g.issued_by,
                    "issuedByLabel": g.issued_by_label,
                    "requestedBy": g.requested_by,
                    "requestedByLabel": g.requested_by_label,
                    "originInitiator": g.origin_initiator,
                    "createdAt": g.created_at,
                    "itemCount": g.items.len(),
                    "items": g.items,
                })
            })
            .collect();
        ticket_list.sort_by(|a, b| {
            let ta = a.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
            let tb = b.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
            tb.cmp(ta)
        });

        let mut by_proj: BTreeMap<String, (String, Vec<Value>)> = BTreeMap::new();
        let mut total_items = 0usize;
        for t in &ticket_list {
            let pid = t
                .get("projectId")
                .and_then(|v| v.as_str())
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                .to_string();
            let pname = t.get("projectName").and_then(|v| v.as_str()).unwrap_or(&pid).to_string();
            let ic = t.get("itemCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            total_items += ic;
            by_proj.entry(pid).or_insert_with(|| (pname, Vec::new())).1.push(t.clone());
        }
        let projects: Vec<Value> = by_proj
            .into_iter()
            .map(|(pid, (pname, tks))| {
                let ic: usize = tks
                    .iter()
                    .map(|x| x.get("itemCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize)
                    .sum();
                json!({
                    "projectId": pid,
                    "projectName": pname,
                    "ticketCount": tks.len(),
                    "itemCount": ic,
                    "tickets": tks,
                })
            })
            .collect();

        json!({
            "totalTickets": ticket_list.len(),
            "totalItems": total_items,
            "projects": projects,
            "tickets": ticket_list,
        })
    }

    /// Resolve 1..N approval items for a ticket in a single batch submission from the Approval Inbox.
    pub async fn resolve_approval_inbox_batch(
        self: &Arc<Self>,
        items: Vec<(String, String, Option<String>)>,
        actor: &str,
    ) -> Value {
        let mut results = Vec::new();
        let mut resolved = 0usize;
        let mut failed = 0usize;
        for (task_id, decision, note) in items {
            match self
                .resolve_task_approval(&task_id, &decision, actor, note.as_deref())
                .await
            {
                Ok(_) => {
                    resolved += 1;
                    results.push(json!({ "taskId": task_id, "decision": decision, "ok": true }));
                }
                Err(e) => {
                    failed += 1;
                    results.push(json!({ "taskId": task_id, "decision": decision, "ok": false, "error": e.to_string() }));
                }
            }
        }
        json!({
            "ok": failed == 0,
            "resolvedCount": resolved,
            "failedCount": failed,
            "results": results,
        })
    }
}
